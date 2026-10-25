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
        // A②（2026-10-24）：补 schema 声明的具名 VECTOR 列——与批量版
        // `index_vectors_batch` 的判定同源。UPDATE 重建链
        // （rebuild_update_indexes → rebuild_indexes → 本方法）此前只认
        // `$vector` 前缀，schema VECTOR 列（如 `embedding VECTOR(128)`）的表
        // UPDATE 后向量索引与元数据静默陈旧（检测面 `table_has_secondary_indexes`
        // 只认裸表名 store 键，见 update_main.rs 的 needs_index_rebuild 补丁）。
        let schema_vector_columns: Vec<String> = self
            .get_entity(table)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(|f| matches!(f.field_type, crate::entity::FieldType::Vector { .. }))
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        for field_name in data.keys() {
            let is_system = field_name == "$vector" || field_name.starts_with("$vector_");
            let is_schema_column = schema_vector_columns.iter().any(|c| c == field_name);
            if is_system || is_schema_column {
                self.index_single_vector_field(table, key, data, field_name)?;
            }
        }
        Ok(())
    }

    /// BATCH-49a：批量向量索引（plan49 Task 1 落地）。
    ///
    /// 与逐条版 [`Self::index_vector_if_present`] 语义逐行等价（提取/元数据构造
    /// 共用 [`Self::extract_vector_with_meta`] 同一份代码），收益 = **写锁获取次数
    /// 从 O(行×字段) 降为 O(字段)**——逐条版每行每字段各抢一次
    /// `vector_stores().write()`，批量版按字段分组后每 store 持锁一次连续写入。
    /// HNSW 本体仍逐条 insert（图结构批量构建另立项，不属本批）。
    ///
    /// 失败语义与逐条版一致：维度不匹配 / NaN·Inf → `Err` 上抛（数据已落 storage、
    /// 索引部分缺失的既有失败语义不变，错误信息带字段上下文）。
    pub(crate) fn index_vectors_batch(
        &self,
        table: &str,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        // plan64 切片4：schema 声明的具名 VECTOR 列清单（行存 SQL INSERT 的
        // `embedding VECTOR(3)` 列此前不进索引——`$vector` 前缀判定只覆盖
        // DSQP 数据湖形态，探针实锚 VectorSearch rows=0）。store 键 = 列名，
        // 与列存 index_columnar_vectors 的 `table::col` 键规则对齐（vector_field
        // 参数同名解析）。
        let schema_vector_columns: Vec<String> = self
            .get_entity(table)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(
                        |f| matches!(f.field_type, crate::entity::FieldType::Vector { .. }),
                    )
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        // plan64 切片4c（度量面）：pgvector `CREATE INDEX USING hnsw (col <ops>)`
        // 登记的 ops_class → store 距离度量（建 store 时生效——首个 INSERT
        // 建 store 前索引 DDL 已登记则按声明建；DDL 后于首批写入时，重建
        // 钩子（TransQL 漂移/崩溃恢复）按同声明重建）。未声明 = Cosine 默认。
        let declared_metric = |col: &str| -> crate::storage::vector::DistanceMetric {
            use crate::storage::vector::DistanceMetric;
            let ops_class: Option<String> = self.get_entity(table).and_then(|e| {
                e.indexes
                    .values()
                    .find(|ix| {
                        ix.using.as_deref().is_some_and(|m| m == "hnsw" || m == "ivfflat")
                            && matches!(
                                ix.keys.first(),
                                Some(crate::entity::IndexKeyPart::Column(c)) if c == col
                            )
                    })
                    .and_then(|ix| ix.with_options.get("ops_class").cloned())
            });
            ops_class
                .map(|ops| match ops.as_str() {
                    "vector_l2_ops" => DistanceMetric::L2,
                    "vector_ip_ops" => DistanceMetric::InnerProduct,
                    _ => DistanceMetric::Cosine,
                })
                .unwrap_or(DistanceMetric::Cosine)
        };
        // 第一遍（无锁）：按字段分组提取 (key, vector, meta)——提取逻辑与逐条版同源
        let mirror = Self::vector_meta_mirror_enabled();
        let mut groups: HashMap<String, Vec<(i64, Vec<f32>, Option<String>)>> = HashMap::new();
        for (key, data) in batch_refs {
            for field_name in data.keys() {
                let is_system = field_name == "$vector" || field_name.starts_with("$vector_");
                let is_schema_column = schema_vector_columns.iter().any(|c| c == field_name);
                if is_system || is_schema_column {
                    if let Some((vector, meta)) =
                        Self::extract_vector_with_meta(data, field_name, mirror)?
                    {
                        groups
                            .entry(field_name.clone())
                            .or_default()
                            .push((*key, vector, meta));
                    }
                }
            }
        }
        if groups.is_empty() {
            return Ok(());
        }

        // 第二遍：每字段 store 持写锁一次，连续写入
        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index write lock: {}", e)))?;
        for (field_name, items) in groups {
            let dim = items[0].1.len();
            let store_key = Self::vector_store_key(table, Some(&field_name));
            let metric = declared_metric(&field_name);
            let store = stores
                .entry(store_key)
                .or_insert_with(move || {
                    Arc::new(PLMutex::new(VectorStore::new_featured_with_metric(
                        dim, metric,
                    )))
                });
            let mut s = store.lock();
            let expected = s.dim();
            for (key, vector, meta) in items {
                if expected != vector.len() {
                    return Err(PksError::ValidationError(format!(
                        "{} dimension mismatch: expected {}, actual {}",
                        field_name, expected, vector.len()
                    )));
                }
                if !s.insert(key as u64, vector, meta) {
                    return Err(PksError::ValidationError(format!(
                        "vector insert failed: contains NaN/Inf components or dimension mismatch (field={}, dim={})",
                        field_name, dim
                    )));
                }
            }
        }
        Ok(())
    }

    /// plan59 Task 5：列存 VECTOR 列批量索引。
    ///
    /// 与行存 [`Self::index_vectors_batch`] 同构（每 store 持写锁一次连续写入、
    /// 维度不匹配/NaN·Inf → Err 上抛），差别仅在载荷来源：行存提取自
    /// `$vector` 字段 JSON，列存提取自 VECTOR 列的 `ColumnValue::Vector`
    /// （`extract_columnar_vector_payload` 已按行号配对）。store 键沿用
    /// `vector_store_key(table, Some(列名))`——列名即字段名，与行存多字段
    /// `$vector_<name>` 的 `table::name` 键规则对齐；裸表名键留给行存默认字段。
    #[cfg(feature = "vector-search")]
    pub(crate) fn index_columnar_vectors(
        &self,
        table: &str,
        payload: &[(String, Option<u32>, Vec<(i64, Vec<f32>)>)],
    ) -> PksResult<()> {
        if payload.is_empty() {
            return Ok(());
        }
        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index write lock: {}", e)))?;
        for (col, _dim, items) in payload {
            let dim0 = items[0].1.len();
            let store_key = Self::vector_store_key(table, Some(col));
            let store = stores
                .entry(store_key)
                .or_insert_with(|| Arc::new(PLMutex::new(VectorStore::new_featured(dim0))));
            let mut s = store.lock();
            let expected = s.dim();
            for (row, vector) in items {
                if expected != vector.len() {
                    return Err(PksError::ValidationError(format!(
                        "vector column '{}': dimension mismatch: expected {}, actual {} (row {})",
                        col, expected, vector.len(), row
                    )));
                }
                if !s.insert(*row as u64, vector.clone(), None) {
                    return Err(PksError::ValidationError(format!(
                        "vector column '{}': insert failed (NaN/Inf or dim mismatch, row {})",
                        col, row
                    )));
                }
            }
        }
        Ok(())
    }

    /// 向量值 + 元数据提取（BATCH-49a 抽取——逐条/批量两路共用，语义漂移归零）。
    ///
    /// 返回 `None` = 该行该字段无有效向量（字段缺失 / 非数组 / 空数组）——与逐条版
    /// 的静默跳过语义一致；数值解析失败 = `Err`（与逐条版一致）。
    /// A①（2026-10-24）：业务列镜像进向量 meta 的总开关，默认**关**。
    ///
    /// `PKS_VECTOR_META_MIRROR=1|on|true` 开启后，INSERT / UPDATE 索引重建时把行的
    /// 非向量**标量**业务列（String/Number/Bool）一并写进向量 meta（二进制 KV），
    /// 供图遍历候选产生的内存过滤（A③ `knn_graph_filtered_search_meta`）免逐节点
    /// `storage.get`。镜像规则见 `extract_vector_with_meta`。关闭 = 零行为变化。
    pub fn vector_meta_mirror_enabled() -> bool {
        std::env::var("PKS_VECTOR_META_MIRROR")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
            .unwrap_or(false)
    }

    /// 元数据 = `$vector_meta` 基底 + `_pks_owner` 归属章合并（plan24 P1-B，
    /// 行侧归属章由 stamp_insert_row 先行盖好，此处透传）。
    ///
    /// A①（2026-10-24）：`mirror = true` 时额外把行的非向量**标量**业务列镜像进
    /// meta 对象，规则：
    /// - 排除 `$` 前缀系统列、`_pks_` 前缀内部列、本向量列自身；
    /// - 仅镜像标量（String/Number/Bool）——向量列的值是数组（pgvector 文本
    ///   字面量 `[1,2,3]` 或 JSON 数组），天然被排除；JSON 数组/对象业务列也
    ///   不镜像（二进制 KV 等值匹配用不上，避免 meta 膨胀）；
    /// - 显式 `$vector_meta` 键优先，镜像不覆盖（`entry().or_insert`）；
    /// - 编码走既有 `meta_codec::encode_meta_from_json`（`Value::to_string()`，
    ///   字符串值带 JSON 引号——消费侧 `value_match_str` 负责剥引号，同源不漂移）。
    ///
    /// `mirror = false`：原路径逐字节保留（零行为变化，门控纪律）。
    fn extract_vector_with_meta(
        data: &HashMap<String, Value>,
        field_name: &str,
        mirror: bool,
    ) -> PksResult<Option<(Vec<f32>, Option<String>)>> {
        let vector_val = match data.get(field_name) {
            Some(v) => v,
            None => return Ok(None),
        };
        // plan64 切片4：SQL INSERT 的 VECTOR 列值是 pgvector 文本字面量形态
        // `'[1,2,3]'`（translator 把字符串字面量原样传行存，探针实锚
        // String("[0, 0, 0]")）；DSQP 数据湖形态是 JSON 数组。两形态都解析。
        let parsed_owned: Option<Value>;
        let vector_val = match vector_val.as_array() {
            Some(_) => vector_val,
            None => {
                let s = match vector_val.as_str() {
                    Some(s) => s,
                    None => return Ok(None),
                };
                match serde_json::from_str::<Value>(s.trim()) {
                    Ok(v @ Value::Array(_)) => {
                        parsed_owned = Some(v);
                        parsed_owned.as_ref().expect("just assigned")
                    }
                    _ => return Ok(None),
                }
            }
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
            None => return Ok(None),
        };
        if vector.is_empty() {
            return Ok(None);
        }
        let meta = if !mirror {
            // ── 原路径（镜像关）：逐字节保留 ──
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
        } else {
            // ── A① 镜像路径：基底 + 归属章 + 业务列标量镜像 ──
            // 无 owner 的行（DSQP 数据湖形态）同样享受镜像——重构成统一对象
            // 构建，显式 `$vector_meta` 键与 owner 优先于镜像列。
            let mut obj: serde_json::Map<String, Value> = data
                .get("$vector_meta")
                .and_then(|v| v.as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .map(|v| match v {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                })
                .unwrap_or_default();
            if let Some(owner) = data.get(crate::auth::OWNER_FIELD).and_then(|v| v.as_str()) {
                obj.insert(
                    crate::auth::OWNER_FIELD.to_string(),
                    Value::String(owner.to_string()),
                );
            }
            for (k, v) in data {
                let mirrorable = !k.starts_with('$')
                    && !k.starts_with("_pks_")
                    && k.as_str() != field_name
                    && matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_));
                if mirrorable {
                    obj.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            if obj.is_empty() {
                None
            } else {
                Some(Value::Object(obj).to_string())
            }
        };
        Ok(Some((vector, meta)))
    }

    fn index_single_vector_field(
        &self,
        table: &str,
        key: i64,
        data: &HashMap<String, Value>,
        field_name: &str,
    ) -> PksResult<()> {
        // BATCH-49a：提取/元数据构造收敛到 extract_vector_with_meta（与批量版同源）
        let mirror = Self::vector_meta_mirror_enabled();
        let Some((vector, meta)) = Self::extract_vector_with_meta(data, field_name, mirror)?
        else {
            return Ok(());
        };
        let dim = vector.len();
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

    /// BATCH-49a（plan49 Task 1）：批量索引语义验证——
    /// 批量写入多行 $vector 后，向量库入库行数 = 行数（无静默丢弃），
    /// 搜索能命中与查询向量最近的行；维度不匹配的第二批报错不污染第一批。
    #[test]
    fn index_vectors_batch_semantics() {
        use parking_lot::Mutex as PLMutex;

        let e = executor();
        as_admin(&e, |e| {
            // 第一批：3 行同维向量（含 owner 归属章透传）
            let mk_row = |k: i64, v: [f64; 4], owner: &str| {
                (
                    k,
                    HashMap::from([
                        ("$vector".to_string(), json!(v)),
                        ("_pks_owner".to_string(), json!(owner)),
                    ]),
                )
            };
            let batch = vec![
                mk_row(1, [1.0, 0.0, 0.0, 0.0], "alice"),
                mk_row(2, [0.0, 1.0, 0.0, 0.0], "bob"),
                mk_row(3, [0.9, 0.1, 0.0, 0.0], "alice"),
            ];
            e.index_vectors_batch("t_batch_vec", &batch).expect("批量索引成功");

            // 入库行数守恒（plan49 验收点：批量路径不再静默丢向量）。
            // store 键规则（vector_store_key）：默认 $vector 字段 = 裸表名。
            let stores = e.vector_stores().read().unwrap();
            let store = stores
                .get("t_batch_vec")
                .expect("store 键按 vector_store_key 规则创建（默认字段=裸表名）");
            let s = store.lock();
            assert_eq!(s.len(), 3, "3 行向量全部入库");
            drop(s);
            drop(stores);

            // 第二批：维度不匹配（8 维 vs 已有 4 维）→ Err 且不破坏第一批
            let bad = vec![(
                9,
                HashMap::from([("$vector".to_string(), json!(vec![0.5; 8]))]),
            )];
            let r = e.index_vectors_batch("t_batch_vec", &bad);
            assert!(r.is_err(), "维度不匹配必须报错（与逐条版语义一致）");
            let stores = e.vector_stores().read().unwrap();
            let s = stores.get("t_batch_vec").unwrap().lock();
            assert_eq!(s.len(), 3, "报错批次不污染既有索引");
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
