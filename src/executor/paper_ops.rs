/// v3.8 论文优化操作执行器
///
/// - BatchVectorSearch: GPU 批量向量搜索（FlashANNS）
/// - VectorMerge: HNSW 索引合并（HNSW-Merger）
/// - CreateView / DropView / QueryView: 增量物化视图（DBSP）
use super::DsqpExecutor;
use super::{INDEX_REBUILD_LOCK, VECTOR_STORES};
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::pks_backend::Row;
use crate::storage::vector::{VectorId, VectorStore};

use serde_json::json;
use std::collections::HashMap;

// ── 独立辅助函数 ──────────────────────────────────────────────────

/// 从请求中解析批量向量搜索参数（queries 向量列表和 k 值）
fn parse_batch_search_params(req: &DsqpRequest) -> (Vec<Vec<f32>>, usize) {
    let queries: Vec<Vec<f32>> = req
        .data_map()
        .get("queries")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let k = req
        .data_map()
        .get("k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    (queries, k)
}

/// 对每条查询向量执行搜索，收集全部结果行
/// 使用 batch_search 走 GustANN 分区调度 + GPU 批量计算，而非串行逐条
fn collect_batch_search_results(
    store: &mut VectorStore,
    queries: &[Vec<f32>],
    k: usize,
) -> Vec<HashMap<String, serde_json::Value>> {
    let batch_results = store.batch_search(queries, k);
    batch_results
        .into_iter()
        .map(|hits| {
            let mut row = HashMap::new();
            row.insert(
                "results".into(),
                json!(hits
                    .into_iter()
                    .map(|r| json!({"id": r.id, "distance": r.score}))
                    .collect::<Vec<_>>()),
            );
            row
        })
        .collect()
}

/// 构建向量存储未找到时的错误响应
fn batch_search_store_not_found(table: &str) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: Some(0),
        operation: "batch_vector_search".into(),
        table: table.to_string(),
        error: Some("vector store not found".into()),
        error_code: Some(DsqpErrorCode::TableNotFound),
        ..Default::default()
    }
}

/// 解析并验证创建视图请求参数（view_name 和 view_type）
fn parse_create_view_params(data: &HashMap<String, serde_json::Value>) -> Option<(String, String)> {
    let view_name = data
        .get("view_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if view_name.is_empty() { return None; }
    let view_type_str = data
        .get("view_type").and_then(|v| v.as_str()).unwrap_or("projection").to_string();
    Some((view_name, view_type_str))
}

/// 构建视图参数校验失败响应
fn invalid_view_response(table: &str, error: String) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![], total: Some(0),
        operation: "create_view".into(), table: table.to_string(),
        error: Some(error), error_code: Some(DsqpErrorCode::InvalidRequest),
        ..Default::default()
    }
}

/// 解析聚合视图参数
fn parse_aggregate_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> crate::storage::materialized_view::ViewType {
    use crate::storage::materialized_view::{AggFn, ViewType};
    let field = data.get("field").and_then(|v| v.as_str()).unwrap_or("id").to_string();
    let function = match data.get("function").and_then(|v| v.as_str()).unwrap_or("count") {
        "sum" => AggFn::Sum, "avg" => AggFn::Avg, _ => AggFn::Count,
    };
    ViewType::Aggregate { field, function }
}

/// 解析视图类型参数并构造 ViewType
fn parse_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> Option<crate::storage::materialized_view::ViewType> {
    use crate::storage::materialized_view::ViewType;
    let vt_str = data.get("view_type").and_then(|v| v.as_str()).unwrap_or("projection");
    match vt_str {
        "projection" => {
            let fields: Vec<String> = data
                .get("fields")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Projection { fields })
        }
        "filter" => {
            let condition: HashMap<String, serde_json::Value> = data
                .get("condition")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Filter { condition })
        }
        "aggregate" => Some(parse_aggregate_view_type(data)),
        _ => None,
    }
}

/// 构建视图创建成功响应
fn build_view_created_response(view_name: &str, view_type_str: &str, table: &str) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("view_name".into(), json!(view_name));
    result.insert("view_type".into(), json!(view_type_str));
    result.insert("status".into(), json!("created"));
    DsqpResponse {
        status: "success".into(),
        data: vec![result], total: Some(1),
        operation: "create_view".into(), table: table.to_string(),
        error: None, error_code: None,
        ..Default::default()
    }
}

/// 构建视图创建失败响应
fn build_view_error_response(error: String, table: &str) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("error".into(), json!(error));
    DsqpResponse {
        status: "error".into(),
        data: vec![result], total: Some(0),
        operation: "create_view".into(), table: table.to_string(),
        error: Some(error), error_code: Some(DsqpErrorCode::InternalError),
        ..Default::default()
    }
}

/// 构建视图查询结果响应（根据结果类型分发）
fn build_view_query_response(
    result: crate::storage::materialized_view::ViewQueryResult,
    table: &str,
) -> DsqpResponse {
    use crate::storage::materialized_view::ViewQueryResult;
    match result {
        ViewQueryResult::Rows(rows) => {
            let total = rows.len() as u64;
            DsqpResponse {
                status: "success".into(),
                data: rows, total: Some(total),
                operation: "query_view".into(), table: table.to_string(),
                error: None, error_code: None,
                ..Default::default()
            }
        }
        ViewQueryResult::Aggregate(agg) => DsqpResponse {
            status: "success".into(),
            data: vec![agg], total: Some(1),
            operation: "query_view".into(), table: table.to_string(),
            error: None, error_code: None,
            ..Default::default()
        },
    }
}

// ── DsqpExecutor 实现 ────────────────────────────────────────────

impl DsqpExecutor {
    /// 批量向量搜索（FlashANNS, SIGMOD 2026）
    pub fn execute_batch_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let (queries, k) = parse_batch_search_params(req);
        if queries.is_empty() {
            return Ok(DsqpResponse {
                status: "success".into(),
                data: vec![], total: Some(0),
                operation: "batch_vector_search".into(),
                table: req.table.clone(), error: None, error_code: None,
                ..Default::default()
            });
        }
        let _index_read_guard = INDEX_REBUILD_LOCK.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());
        let mut stores = VECTOR_STORES.write()
            .map_err(|e| crate::error::PksError::Internal(format!("获取向量索引失败: {}", e)))?;
        let store = match stores.get_mut(&store_key) {
            Some(s) => s,
            None => return Ok(batch_search_store_not_found(&req.table)),
        };
        let mut store = store.lock();
        let results = collect_batch_search_results(&mut store, &queries, k);
        Ok(DsqpResponse {
            status: "success".into(),
            data: results, total: Some(queries.len() as u64),
            operation: "batch_vector_search".into(),
            table: req.table.clone(), error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 向量索引合并（HNSW-Merger, SIGMOD 2026）
    ///
    /// 当前架构说明：
    /// execute_vector_merge 操作的是 storage 层（PksBackend trait），
    /// 而 HnswIndex::merge 是向量索引层的操作。两层分离，无法直接调用 merge。
    ///
    /// 采用 snapshot+insert 方式桥接两层：
    /// 1. 读锁获取源 VectorStore 的向量快照
    /// 2. 写锁获取目标 VectorStore，逐条 insert（等价于 HnswIndex::merge 的逐个 insert 路径）
    ///    不直接调用 HnswIndex::merge 是因为 VECTOR_STORES 是单个 RwLock，
    ///    无法同时持有源（&HnswIndex）和目标（&mut HnswIndex）。
    pub fn execute_vector_merge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data = req.data_map();
        let source_table = data.get("source_table").and_then(|v| v.as_str()).unwrap_or("");
        if source_table.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![], total: Some(0),
                operation: "vector_merge".into(), table: req.table.clone(),
                error: Some("source_table is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
                ..Default::default()
            });
        }
        // 注意：当前走逐行 insert（executor 层无法直接访问 HnswIndex::merge）
        tracing::info!("vector merge: {} -> {}, using row-level insert", source_table, req.table);
        // 行级存储合并：扫描源表 → 逐行 insert 目标表（storage 层 / PksBackend）
        tracing::info!(
            "vector merge: using row-level insert (HNSW merge bridged via snapshot+insert from VECTOR_STORES)"
        );
        let source_rows = self.storage.scan(source_table)?;
        let merged_count = self.merge_source_rows(&source_rows, &req.table);

        // HNSW-Merger (SIGMOD 2026): 合并向量索引层
        let vec_merged = self.merge_vector_indices(
            source_table,
            &req.table,
            req.vector_field.as_deref(),
        );

        let mut result = HashMap::new();
        result.insert("merged_count".into(), json!(merged_count));
        result.insert("vector_index_merged".into(), json!(vec_merged));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result], total: Some(merged_count),
            operation: "vector_merge".into(), table: req.table.clone(),
            error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 逐行将源表数据合并到目标表（二进制旋转，Row 直接传递）
    fn merge_source_rows(&self, source_rows: &[Row], target_table: &str) -> u64 {
        let mut count = 0u64;
        for row in source_rows {
            let json_map: HashMap<String, serde_json::Value> = row
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                .collect();
            if self.storage.insert(target_table, row.key, json_map).is_ok() {
                count += 1;
            }
        }
        count
    }

    /// 合并源表和目标表的向量索引（HNSW-Merger, SIGMOD 2026）
    ///
    /// 采用 snapshot+insert 方式桥接 storage 层和向量索引层：
    /// 1. 读锁获取源 VectorStore 的向量快照（含元数据）
    /// 2. 写锁获取目标 VectorStore，逐条 insert_raw_meta
    ///
    /// 这等价于 HnswIndex::merge 的逐个 insert 路径，
    /// 同时保留了 VectorStore 层的 PDX/TurboQuant/BloomFilter 等副索引同步。
    fn merge_vector_indices(
        &self,
        source_table: &str,
        target_table: &str,
        vector_field: Option<&str>,
    ) -> usize {
        let _index_write_guard = INDEX_REBUILD_LOCK.write();
        // Step 1: 读锁获取源 VectorStore 的向量快照 + 元数据
        let source_data: Vec<(VectorId, Vec<f32>, Option<Vec<u8>>)> = {
            let stores = match VECTOR_STORES.read() {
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

        // Step 2: 写锁获取目标 VectorStore，逐条 insert
        let mut merged = 0usize;
        if let Ok(mut stores) = VECTOR_STORES.write() {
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
    pub fn execute_create_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view::{self, ViewDefinition};
        let data = req.data_map();
        let (view_name, view_type_str) = match parse_create_view_params(&data) {
            Some(p) => p,
            None => return Ok(invalid_view_response(
                &req.table, "view_name is required".into(),
            )),
        };
        let vt = match parse_view_type(&data) {
            Some(vt) => vt,
            None => return Ok(invalid_view_response(
                &req.table, format!("unknown view_type: {}", view_type_str),
            )),
        };
        let def = ViewDefinition {
            name: view_name.clone(), source_table: req.table.clone(), view_type: vt,
        };
        match materialized_view::create_view(def) {
            Ok(_) => Ok(build_view_created_response(&view_name, &view_type_str, &req.table)),
            Err(e) => Ok(build_view_error_response(e, &req.table)),
        }
    }

    /// 删除物化视图
    pub fn execute_drop_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view;
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");
        let dropped = materialized_view::drop_view(view_name);
        let mut result = HashMap::new();
        result.insert("view_name".into(), json!(view_name));
        result.insert("dropped".into(), json!(dropped));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result], total: Some(if dropped { 1 } else { 0 }),
            operation: "drop_view".into(), table: req.table.clone(),
            error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 查询物化视图（O(1) 直接返回缓存结果）
    pub fn execute_query_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view;
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");
        match materialized_view::query_view(view_name) {
            Some(result) => Ok(build_view_query_response(result, &req.table)),
            None => Ok(DsqpResponse {
                status: "error".into(),
                data: vec![], total: Some(0),
                operation: "query_view".into(), table: req.table.clone(),
                error: Some(format!("view '{}' not found", view_name)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            }),
        }
    }
}
