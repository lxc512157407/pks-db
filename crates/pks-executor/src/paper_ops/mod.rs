//! 实现成熟度: [Partial]
//!
mod drop_table;
/// v3.8 论文优化操作执行器
///
/// - BatchVectorSearch: GPU 批量向量搜索（FlashANNS）
/// - VectorMerge: HNSW 索引合并（HNSW-Merger）
/// - CreateView / DropView / QueryView: 增量物化视图（DBSP）
mod helpers;

use super::DsqpExecutor;
#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use crate::error::PksResult;
#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
#[cfg(feature = "vector-search")]
use crate::storage::pks_backend::Row;
#[cfg(feature = "vector-search")]
use crate::storage::vector::VectorId;

#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use serde_json::json;
#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use std::collections::HashMap;

#[cfg(any(feature = "vector-search", feature = "mat-view"))]
use helpers::*;

// ── DsqpExecutor 实现 ────────────────────────────────────────────

impl DsqpExecutor {
    /// 批量向量搜索（FlashANNS, SIGMOD 2026）
    #[cfg(feature = "vector-search")]
    pub fn execute_batch_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let (queries, k) = parse_batch_search_params(req);
        if queries.is_empty() {
            return Ok(DsqpResponse {
                status: "success".into(),
                data: vec![],
                total: Some(0),
                operation: "batch_vector_search".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            });
        }
        let _index_read_guard = self.index_rebuild_lock.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());
        // H74 修复：批量搜索是只读操作，使用 read() + clone Arc 避免写锁阻塞
        let store_arc = {
            let stores = self.vector_stores().read().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to get vector index: {}", e))
            })?;
            match stores.get(&store_key) {
                Some(s) => std::sync::Arc::clone(s),
                None => return Ok(batch_search_store_not_found(&req.table)),
            }
        };
        let mut store = store_arc.lock();
        let results = collect_batch_search_results(&mut store, &queries, k);
        Ok(DsqpResponse {
            status: "success".into(),
            data: results,
            total: Some(queries.len() as u64),
            operation: "batch_vector_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 向量索引合并（HNSW-Merger, SIGMOD 2026）
    ///
    /// 采用 snapshot+insert 方式桥接两层：
    /// 1. 读锁获取源 VectorStore 的向量快照
    /// 2. 写锁获取目标 VectorStore，逐条 insert
    #[cfg(feature = "vector-search")]
    pub fn execute_vector_merge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data = req.data_map();
        let source_table = data
            .get("source_table")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if source_table.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "vector_merge".into(),
                table: req.table.clone(),
                error: Some("source_table is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
                ..Default::default()
            });
        }
        tracing::info!(
            "vector merge: {} -> {}, using row-level insert",
            source_table,
            req.table
        );
        let source_rows = self.storage.scan(source_table)?;
        let (merged_count, skipped_count) = self.merge_source_rows(&source_rows, &req.table);
        let vec_merged =
            self.merge_vector_indices(source_table, &req.table, req.vector_field.as_deref());

        let mut result = HashMap::new();
        result.insert("merged_count".into(), json!(merged_count));
        result.insert("skipped_count".into(), json!(skipped_count));
        result.insert("vector_index_merged".into(), json!(vec_merged));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result],
            total: Some(merged_count),
            operation: "vector_merge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 逐行将源表数据合并到目标表
    ///
    /// 返回 `(inserted, skipped)`：inserted 为成功插入行数，skipped 为因唯一键冲突等
    /// 原因被丢弃的行数。调用方可据此判断是否有数据丢失。
    #[cfg(feature = "vector-search")]
    fn merge_source_rows(&self, source_rows: &[Row], target_table: &str) -> (u64, u64) {
        let mut inserted = 0u64;
        let mut skipped = 0u64;
        for row in source_rows {
            let json_map: HashMap<String, serde_json::Value> = row
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                .collect();
            if self.storage.insert(target_table, row.key, json_map).is_ok() {
                inserted += 1;
            } else {
                skipped += 1;
            }
        }
        (inserted, skipped)
    }

    /// 合并源表和目标表的向量索引（HNSW-Merger, SIGMOD 2026）
    #[cfg(feature = "vector-search")]
    fn merge_vector_indices(
        &self,
        source_table: &str,
        target_table: &str,
        vector_field: Option<&str>,
    ) -> usize {
        let _index_write_guard = self.index_rebuild_lock.write();
        let source_data: Vec<(VectorId, Vec<f32>, Option<Vec<u8>>)> = {
            let stores = match self.vector_stores().read() {
                Ok(s) => s,
                Err(_) => return 0,
            };
            let source_key = Self::vector_store_key(source_table, vector_field);
            let store = match stores.get(&source_key) {
                Some(s) => s,
                _ => return 0,
            };
            let store = store.lock();
            if store.is_empty() {
                return 0;
            }
            store
                .snapshot()
                .into_iter()
                .map(|(id, vec)| {
                    let meta = store.metadata.get(&id).cloned();
                    (id, vec, meta)
                })
                .collect()
        };

        if source_data.is_empty() {
            return 0;
        }

        tracing::info!(
            source_table = source_table,
            target_table = target_table,
            vector_count = source_data.len(),
            "HNSW-Merger: merging vector indices via snapshot+insert"
        );

        let mut merged = 0usize;
        if let Ok(mut stores) = self.vector_stores().write() {
            let target_key = Self::vector_store_key(target_table, vector_field);
            if let Some(store) = stores.get_mut(&target_key) {
                let mut store = store.lock();
                for (id, vec, meta) in source_data {
                    if store.insert_raw_meta(id, vec, meta) {
                        merged += 1;
                    }
                }
            }
        }
        merged
    }

    /// 创建增量物化视图（DBSP, VLDB 2025）
    #[cfg(feature = "mat-view")]
    pub fn execute_create_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view::ViewDefinition;
        let data = req.data_map();
        let (view_name, view_type_str) = match parse_create_view_params(&data) {
            Some(p) => p,
            None => {
                return Ok(invalid_view_response(
                    &req.table,
                    "view_name is required".into(),
                ));
            }
        };
        let vt = match parse_view_type(&data) {
            Some(vt) => vt,
            None => {
                return Ok(invalid_view_response(
                    &req.table,
                    format!("unknown view_type: {}", view_type_str),
                ));
            }
        };
        if self.entity_graph.get(&req.table).is_none() {
            return Ok(invalid_view_response(
                &req.table,
                format!("source table '{}' not found", req.table),
            ));
        }
        let def = ViewDefinition {
            name: view_name.clone(),
            source_table: req.table.clone(),
            view_type: vt,
            // BATCH4-🔴-10：默认 "id" 主键；未来从 schema 读取真实主键名
            primary_key: "id".to_string(),
        };
        match self.view_manager.create_view(self.observers.as_ref(), def) {
            Ok(_) => Ok(build_view_created_response(
                &view_name,
                &view_type_str,
                &req.table,
            )),
            Err(e) => Ok(build_view_error_response(e, &req.table)),
        }
    }

    /// 删除物化视图
    #[cfg(feature = "mat-view")]
    pub fn execute_drop_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");
        if view_name.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_view".into(),
                table: req.table.clone(),
                error: Some("view_name is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
                ..Default::default()
            });
        }
        let dropped = self.view_manager.drop_view(self.observers.as_ref(), view_name);
        let mut result = HashMap::new();
        result.insert("view_name".into(), json!(view_name));
        result.insert("dropped".into(), json!(dropped));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result],
            total: Some(if dropped { 1 } else { 0 }),
            operation: "drop_view".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
    // B62: execute_drop_table moved to drop_table.rs (tie-lv 3, 56 lines)
    // Removed 122-line inline impl to eliminate duplication (tie-lv 22)
    /// 查询物化视图（O(1) 直接返回缓存结果，DBSP Z-set 增强）
    ///
    /// W5: 接入 ZSetView 增量查询。当视图在 materialized_view 中不存在时，
    /// 回退到 ZSetView 提供表级基数统计（O(1)）。同时为所有查询附加
    /// zset_cardinality 字段。
    #[cfg(feature = "mat-view")]
    pub fn execute_query_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");

        // W5: ZSetView 增量统计（表级基数，O(1)）
        let zset_cardinality = self
            .zset_view
            .read()
            .map(|zv| zv.cardinality(&req.table))
            .unwrap_or(0);

        match self.view_manager.query_view(view_name) {
            Some(result) => {
                let mut resp = build_view_query_response(result, &req.table);
                // 附加 ZSetView 增量统计
                if let Some(map) = resp.data.get_mut(0) {
                    map.insert("zset_cardinality".into(), json!(zset_cardinality));
                }
                Ok(resp)
            }
            None => {
                // 视图未注册时，回退到 ZSetView 统计（表级基数）
                let mut result = HashMap::new();
                result.insert("table".into(), json!(req.table));
                result.insert("zset_cardinality".into(), json!(zset_cardinality));
                result.insert("source".into(), json!("zset_view"));
                Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![result],
                    total: Some(1),
                    operation: "query_view".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                })
            }
        }
    }
}

#[cfg(all(test, feature = "mat-view"))]
mod paper_view_guard_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "src".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        e.entity_graph.insert("src".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn view_req(data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::CreateView,
            table: "src".into(),
            via: HashMap::new(),
            data,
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
    fn create_view_missing_name_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute(&view_req(json!({"view_type": "latest_n"}))).unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("view_name"));
        })
    }

    #[test]
    fn create_view_unknown_type_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&view_req(json!({"view_name": "v1", "view_type": "no_such"})))
                .unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("unknown view_type"));
        })
    }

    #[test]
    fn create_view_unknown_source_table_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = view_req(json!({"view_name": "v2", "view_type": "latest_n"}));
            r.table = "ghost_src".into();
            let resp = e.execute(&r).unwrap();
            // 幽灵源表：error 态锁（消息形态由 invalid_view_response/manager 分支定）
            assert_eq!(resp.status, "error", "{:?}", resp.error);
        })
    }
}
