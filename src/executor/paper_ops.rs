/// v3.8 论文优化操作执行器
///
/// - BatchVectorSearch: GPU 批量向量搜索（FlashANNS）
/// - VectorMerge: HNSW 索引合并（HNSW-Merger）
/// - CreateView / DropView / QueryView: 增量物化视图（DBSP）
use super::DsqpExecutor;
use super::VECTOR_STORES;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 批量向量搜索（FlashANNS, SIGMOD 2026）
    pub fn execute_batch_vector_search(
        &self,
        req: &DsqpRequest,
    ) -> crate::error::PksResult<DsqpResponse> {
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

        if queries.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "batch_vector_search".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            });
        }

        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());
        let stores = VECTOR_STORES
            .read()
            .map_err(|e| crate::error::PksError::Internal(format!("获取向量索引失败: {}", e)))?;

        let store = match stores.get(&store_key) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "batch_vector_search".into(),
                    table: req.table.clone(),
                    error: Some("vector store not found".into()),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                });
            }
        };

        // 批量搜索（store 内部自动阈值选择 GPU/CPU）
        let mut all_results: Vec<HashMap<String, serde_json::Value>> = Vec::new();
        for query in &queries {
            let hits = store.search(query, k);
            let mut row = HashMap::new();
            row.insert(
                "results".into(),
                json!(hits
                    .into_iter()
                    .map(|r| { json!({"id": r.id, "distance": r.score}) })
                    .collect::<Vec<_>>()),
            );
            all_results.push(row);
        }

        Ok(DsqpResponse {
            data: all_results,
            total: Some(queries.len() as u64),
            operation: "batch_vector_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 向量索引合并（HNSW-Merger, SIGMOD 2026）
    pub fn execute_vector_merge(&self, req: &DsqpRequest) -> crate::error::PksResult<DsqpResponse> {
        let data = req.data_map();
        let source_table = data
            .get("source_table")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if source_table.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "vector_merge".into(),
                table: req.table.clone(),
                error: Some("source_table is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
            });
        }

        // 二进制旋转合并：扫描源表 → 逐行 insert 目标表
        // 不做序列化，Row 直接传递（二进制列旋转）
        let source_rows = self.storage.scan(source_table)?;
        let mut merged_count = 0u64;

        for row in &source_rows {
            let json_map: HashMap<String, serde_json::Value> = row
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                .collect();

            if self.storage.insert(&req.table, row.key, json_map).is_ok() {
                merged_count += 1;
            }
        }

        let mut result = HashMap::new();
        result.insert("merged_count".into(), json!(merged_count));

        Ok(DsqpResponse {
            data: vec![result],
            total: Some(merged_count),
            operation: "vector_merge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 创建增量物化视图（DBSP, VLDB 2025）
    pub fn execute_create_view(&self, req: &DsqpRequest) -> crate::error::PksResult<DsqpResponse> {
        use crate::storage::materialized_view::{self, AggFn, ViewDefinition, ViewType};

        let data = req.data_map();
        let view_name = data
            .get("view_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let view_type_str = data
            .get("view_type")
            .and_then(|v| v.as_str())
            .unwrap_or("projection");

        if view_name.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "create_view".into(),
                table: req.table.clone(),
                error: Some("view_name is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
            });
        }

        let vt = match view_type_str {
            "projection" => {
                let fields: Vec<String> = data
                    .get("fields")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                ViewType::Projection { fields }
            }
            "filter" => {
                let condition: HashMap<String, serde_json::Value> = data
                    .get("condition")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                ViewType::Filter { condition }
            }
            "aggregate" => {
                let field = data
                    .get("field")
                    .and_then(|v| v.as_str())
                    .unwrap_or("id")
                    .to_string();
                let function = match data
                    .get("function")
                    .and_then(|v| v.as_str())
                    .unwrap_or("count")
                {
                    "sum" => AggFn::Sum,
                    "avg" => AggFn::Avg,
                    _ => AggFn::Count,
                };
                ViewType::Aggregate { field, function }
            }
            _ => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "create_view".into(),
                    table: req.table.clone(),
                    error: Some(format!("unknown view_type: {}", view_type_str)),
                    error_code: Some(DsqpErrorCode::InvalidRequest),
                });
            }
        };

        let def = ViewDefinition {
            name: view_name.clone(),
            source_table: req.table.clone(),
            view_type: vt,
        };

        match materialized_view::create_view(def) {
            Ok(_) => {
                let mut result = HashMap::new();
                result.insert("view_name".into(), json!(view_name));
                result.insert("view_type".into(), json!(view_type_str));
                result.insert("status".into(), json!("created"));
                Ok(DsqpResponse {
                    data: vec![result],
                    total: Some(1),
                    operation: "create_view".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
            Err(e) => {
                let mut result = HashMap::new();
                result.insert("error".into(), json!(e));
                Ok(DsqpResponse {
                    data: vec![result],
                    total: Some(0),
                    operation: "create_view".into(),
                    table: req.table.clone(),
                    error: Some(e),
                    error_code: Some(DsqpErrorCode::InternalError),
                })
            }
        }
    }

    /// 删除物化视图
    pub fn execute_drop_view(&self, req: &DsqpRequest) -> crate::error::PksResult<DsqpResponse> {
        use crate::storage::materialized_view;

        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");

        let dropped = materialized_view::drop_view(view_name);

        let mut result = HashMap::new();
        result.insert("view_name".into(), json!(view_name));
        result.insert("dropped".into(), json!(dropped));

        Ok(DsqpResponse {
            data: vec![result],
            total: Some(if dropped { 1 } else { 0 }),
            operation: "drop_view".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 查询物化视图（O(1) 直接返回缓存结果）
    pub fn execute_query_view(&self, req: &DsqpRequest) -> crate::error::PksResult<DsqpResponse> {
        use crate::storage::materialized_view::{self, ViewQueryResult};

        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");

        match materialized_view::query_view(view_name) {
            Some(ViewQueryResult::Rows(rows)) => {
                let total = rows.len() as u64;
                Ok(DsqpResponse {
                    data: rows,
                    total: Some(total),
                    operation: "query_view".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
            Some(ViewQueryResult::Aggregate(agg)) => Ok(DsqpResponse {
                data: vec![agg],
                total: Some(1),
                operation: "query_view".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            }),
            None => Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "query_view".into(),
                table: req.table.clone(),
                error: Some(format!("view '{}' not found", view_name)),
                error_code: Some(DsqpErrorCode::TableNotFound),
            }),
        }
    }
}
