//! 向量索引维护模块
//!
//! 职责：
//! 1. 自动索引向量数据（支持 $vector / $vector_<name> 多字段）
//! 2. 压缩向量索引（消除删除碎片）

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::VectorStore;
use parking_lot::Mutex as PLMutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

impl DsqpExecutor {
    /// 自动索引向量数据（支持 $vector / $vector_<name> 多字段）
    pub(crate) fn index_vector_if_present(
        &self,
        table: &str,
        key: i64,
        data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        for field_name in data.keys() {
            if field_name == "$vector" || field_name.starts_with("$vector_") {
                self.index_single_vector_field(table, key, data, field_name)?;
            }
        }
        Ok(())
    }

    fn index_single_vector_field(
        &self,
        table: &str,
        key: i64,
        data: &HashMap<String, Value>,
        field_name: &str,
    ) -> PksResult<()> {
        let vector_val = match data.get(field_name) {
            Some(v) => v,
            None => return Ok(()),
        };
        let vector: Vec<f32> = match vector_val.as_array() {
            Some(arr) => arr
                .iter()
                .enumerate()
                .map(|(idx, v)| {
                    v.as_f64().map(|f| f as f32).ok_or_else(|| {
                        PksError::ValidationError(format!(
                            "{}[{}] must be a number, got {}",
                            field_name, idx, v
                        ))
                    })
                })
                .collect::<PksResult<Vec<_>>>()?,
            None => return Ok(()),
        };
        if vector.is_empty() {
            return Ok(());
        }

        let dim = vector.len();
        // plan24 P1-B：向量索引行级归属——把行侧归属章（_pks_owner，写入路径
        // 已由 stamp_insert_row 盖好）注入向量元数据。行数据进 storage 前后
        // 归属值一致，这里从 data 透传；查询侧 owner 决策注入 filters 后由
        // match_binary_meta 在 ANN 候选筛选时过滤（pre-filter 语义）。
        // 表无归属列 / off 档 / 超管写 → data 无 _pks_owner → 注入空（不裁剪）。
        let meta = {
            let base = data
                .get("$vector_meta")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            match data.get(crate::auth::OWNER_FIELD).and_then(|v| v.as_str()) {
                Some(owner) => {
                    let mut obj = serde_json::Map::new();
                    if let Some(b) = &base
                        && let Ok(serde_json::Value::Object(m)) =
                            serde_json::from_str::<serde_json::Value>(b)
                    {
                        obj = m;
                    }
                    obj.insert(
                        crate::auth::OWNER_FIELD.to_string(),
                        serde_json::Value::String(owner.to_string()),
                    );
                    Some(serde_json::Value::Object(obj).to_string())
                }
                None => base,
            }
        };
        let store_key = Self::vector_store_key(table, Some(field_name));

        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index write lock: {}", e)))?;
        let store = stores
            .entry(store_key)
            .or_insert_with(|| Arc::new(PLMutex::new(VectorStore::new_featured(dim))));
        let mut store = store.lock();
        let expected = store.dim();
        if expected != dim {
            return Err(PksError::ValidationError(format!(
                "{} dimension mismatch: expected {}, actual {}",
                field_name, expected, dim
            )));
        }
        // BATCH14-🔴-1 修复：检查 insert 返回值。
        // insert 返回 false 表示向量含 NaN/Inf 或维度不匹配（维度已在上面检查），
        // 原实况静默丢弃 bool → 上层报 Ok(()) 但向量未入库。
        if !store.insert(key as u64, vector, meta) {
            return Err(PksError::ValidationError(format!(
                "vector insert failed: contains NaN/Inf components or dimension mismatch (field={}, dim={})",
                field_name, dim
            )));
        }
        Ok(())
    }

    /// 压缩向量索引（消除删除碎片）
    pub fn execute_vector_compact(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index write lock: {}", e)))?;

        let (fragment_rate, live_count) = match stores.get_mut(&store_key) {
            Some(store) => {
                let mut store = store.lock();
                (store.compact(), store.len())
            }
            None => {
                return Ok(DsqpResponse::ok(
                    "vector_compact",
                    &req.table,
                    vec![HashMap::from([("message".into(), json!("vector index not found"))])],
                    Some(0),
                ));
            }
        };

        Ok(DsqpResponse::ok(
            "vector_compact",
            &req.table,
            vec![HashMap::from([
                (
                    "fragment_rate".into(),
                    json!(format!("{:.4}", fragment_rate)),
                ),
                ("live_vectors".into(), json!(live_count)),
            ])],
            Some(1),
        ))
    }

    /// F3: 向量索引统计信息（暴露 HybridOptimizerStats）
    pub fn execute_vector_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        let stores = self
            .vector_stores()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index read lock: {}", e)))?;

        let data = match stores.get(&store_key) {
            Some(store) => {
                let store = store.lock();
                let stats = store.optimizer_stats();
                let engine = format!("{:?}", store.engine_type());
                vec![HashMap::from([
                    ("engine".into(), json!(engine)),
                    ("vector_count".into(), json!(store.len())),
                    ("dimensions".into(), json!(store.dim())),
                    (
                        "total_optimizations".into(),
                        json!(stats.total_optimizations),
                    ),
                    ("pre_filter_count".into(), json!(stats.pre_filter_count)),
                    ("post_filter_count".into(), json!(stats.post_filter_count)),
                    ("mid_filter_count".into(), json!(stats.mid_filter_count)),
                    ("cached_filters".into(), json!(stats.cached_filters)),
                ])]
            }
            None => {
                return Ok(DsqpResponse::ok(
                    "vector_stats",
                    &req.table,
                    vec![HashMap::from([("message".into(), json!("vector index not found"))])],
                    Some(0),
                ));
            }
        };

        Ok(DsqpResponse::ok("vector_stats", &req.table, data, Some(1)))
    }
}

#[cfg(all(test, feature = "vector-search"))]
mod index_ops_guard_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ))
    }

    fn req(op: DsqpOperation, table: &str) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: table.into(),
            via: HashMap::new(),
            data: json!({}),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn vector_stats_unknown_table_error_shape() {
        let e = executor();
        as_admin(&e, |e| {
            // 幽灵表：错误或空统计——锁不 panic
            let r = e.execute(&req(DsqpOperation::VectorStats, "ghost_v"));
            match r {
                Ok(resp) => assert_eq!(resp.status, "error", "{:?}", resp.error),
                Err(_) => { /* 显式 Err 也是合法产品行为 */ }
            }
        })
    }

    #[test]
    fn vector_compact_unknown_table_no_panic() {
        let e = executor();
        as_admin(&e, |e| {
            let _ = e.execute(&req(DsqpOperation::VectorCompact, "ghost_v"));
        })
    }
}
