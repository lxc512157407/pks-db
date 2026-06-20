/// v3.8 论文优化操作执行器
///
/// - BatchVectorSearch: GPU 批量向量搜索（FlashANNS）
/// - VectorMerge: HNSW 索引合并（HNSW-Merger）
/// - CreateView / DropView / QueryView: 增量物化视图（DBSP）
mod helpers;

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse, DsqpSuggestion};
use crate::storage::pks_backend::Row;
use crate::storage::vector::VectorId;

use serde_json::json;
use std::collections::HashMap;

use helpers::*;

// ── DsqpExecutor 实现 ────────────────────────────────────────────

impl DsqpExecutor {
    /// 批量向量搜索（FlashANNS, SIGMOD 2026）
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
                crate::error::PksError::Internal(format!("获取向量索引失败: {}", e))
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
        let merged_count = self.merge_source_rows(&source_rows, &req.table);
        let vec_merged =
            self.merge_vector_indices(source_table, &req.table, req.vector_field.as_deref());

        let mut result = HashMap::new();
        result.insert("merged_count".into(), json!(merged_count));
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
    pub fn execute_create_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view::{self, ViewDefinition};
        let data = req.data_map();
        let (view_name, view_type_str) = match parse_create_view_params(&data) {
            Some(p) => p,
            None => {
                return Ok(invalid_view_response(
                    &req.table,
                    "view_name is required".into(),
                ))
            }
        };
        let vt = match parse_view_type(&data) {
            Some(vt) => vt,
            None => {
                return Ok(invalid_view_response(
                    &req.table,
                    format!("unknown view_type: {}", view_type_str),
                ))
            }
        };
        let def = ViewDefinition {
            name: view_name.clone(),
            source_table: req.table.clone(),
            view_type: vt,
        };
        match materialized_view::create_view(def) {
            Ok(_) => Ok(build_view_created_response(
                &view_name,
                &view_type_str,
                &req.table,
            )),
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
            data: vec![result],
            total: Some(if dropped { 1 } else { 0 }),
            operation: "drop_view".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 删除表（DROP TABLE）— 带安全检查
    ///
    /// 三层安全检查：
    /// 1. 表存在性检查：表不存在则返回 TableNotFound
    /// 2. 数据量检查：表有数据时要求 confirm="force"
    /// 3. 依赖检查：其他表通过 relation_graph 引用本表时拒绝删除
    pub fn execute_drop_table(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = &req.table;

        if table.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: String::new(),
                error: Some("表名不能为空".into()),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        if self.entity_graph.get(table).is_none() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!("表 '{}' 不存在，无法删除", table)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        let row_count = self.storage.count(table).unwrap_or(0);
        let confirm = req.confirm.as_deref().unwrap_or("");

        if row_count > 0 && confirm != "force" {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(row_count),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!(
                    "表 '{}' 包含 {} 条数据，删除将永久丢失。如确认删除，请添加 \"confirm\": \"force\"",
                    table, row_count
                )),
                error_code: Some(DsqpErrorCode::ConfirmRequired),
                retryable: Some(true),
                suggestion: Some(DsqpSuggestion {
                    message: format!(
                        "表 {} 有 {} 条数据，如需强制删除请设置 confirm=force",
                        table, row_count
                    ),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        // 检查关系依赖
        let dependents: Vec<String> = {
            let adj = self.relation_graph.adjacency.read();
            adj.iter()
                .filter(|(src, _)| src.as_str() != table)
                .filter_map(|(src, edges)| {
                    if edges.iter().any(|e| &e.target_table == table) {
                        Some(src.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };

        if !dependents.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(dependents.len() as u64),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!(
                    "表 '{}' 被以下表引用：{}，请先删除这些表的关系定义",
                    table,
                    dependents.join(", ")
                )),
                error_code: Some(DsqpErrorCode::TableNotFound),
                suggestion: Some(DsqpSuggestion {
                    message: format!(
                        "需先解除依赖关系：{} → {}",
                        dependents.join(", "),
                        table
                    ),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        // 执行删除
        self.storage.drop_table(table)?;
        self.entity_graph.remove(table);
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);

        if let Ok(mut vs) = self.vector_stores.write() {
            vs.remove(table);
        }
        if let Ok(mut ti) = self.text_indexes.write() {
            ti.remove(table);
        }
        if let Ok(mut di) = self.dedup_indexes.write() {
            di.remove(table);
        }

        let mut result = HashMap::new();
        result.insert("table".into(), json!(table));
        result.insert("dropped".into(), json!(true));
        result.insert("rows_deleted".into(), json!(row_count));

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result],
            total: Some(1),
            operation: "drop_table".into(),
            table: table.clone(),
            error: None,
            error_code: None,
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
                data: vec![],
                total: Some(0),
                operation: "query_view".into(),
                table: req.table.clone(),
                error: Some(format!("view '{}' not found", view_name)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            }),
        }
    }
}
