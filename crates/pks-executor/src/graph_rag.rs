//! GraphRAG 模块 - 通过 GraphRagEngine 实现完整搜索流程
//!
//! 职责：
//! 1. 文档插入（实体抽取 + 向量化 + 知识图谱构建）
//! 2. 语义搜索（涟漪扩散 + 向量搜索 + RRF + 图重排序）
//! 3. 社区发现

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::graph_rag::{
    GraphRagEngine, build_communities_response, build_graph_rag_search_response,
};
// Triple 不再需要手动导入（双图漂移修复后共享 KG 直接写入）
use serde_json::json;
use std::collections::HashMap;

/// 默认向量维度
const DEFAULT_DIM: usize = 128;

impl DsqpExecutor {
    /// 执行 GraphRAG 实体插入
    pub fn execute_graph_rag_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .data
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| crate::error::PksError::ValidationError("the text field is required".into()))?;

        let doc_id: u64 = req
            .data
            .get("doc_id")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| crate::error::PksError::ValidationError("the doc_id field is required".into()))?;

        // GraphRagEngine.insert_doc 一次性完成实体抽取 + 向量化 + KG 构建，
        // 并返回已抽取的三元组。修复双图漂移：GraphRagEngine 与 KgManager
        // 共享同一个 Arc<RwLock<KnowledgeGraph>>，不再需要重复写入 KG_GRAPHS。
        let extracted = {
            let mut engines = self.graph_rag_engines().write().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to acquire GraphRAG engine lock: {}", e))
            })?;

            // 修复双图漂移：从 KgManager 获取共享 KG Arc，
            // 注入 GraphRagEngine::with_shared_kg() → 两个引擎共享同一份图数据
            let shared_kg = {
                let mut kg = self.kg_graphs().write().map_err(|e| {
                    crate::error::PksError::Internal(format!("failed to acquire knowledge-graph lock: {}", e))
                })?;
                kg.shared_arc(&req.table)
            };

            let engine = engines
                .entry(req.table.clone())
                .or_insert_with(|| GraphRagEngine::with_shared_kg(DEFAULT_DIM, shared_kg));
            engine.insert_doc(doc_id, text)?
        };
        let entity_count = extracted.len();

        // 双图漂移修复后：三元组已通过共享 KG 直接写入（insert_doc → insert_triples_to_kg
        // → self.kg.write() → 与 KgManager 是同一个 Arc），无需再手动复制到 kg_graphs。

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("doc_id".into(), json!(doc_id)),
                ("entity_count".into(), json!(entity_count)),
            ])],
            total: Some(1),
            operation: "graph_rag_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 执行 GraphRAG 语义搜索（完整流程：涟漪 + 向量 + RRF + 重排序）
    ///
    /// B34: communities_cache 已改为 Mutex 内部可变性，get_communities() 可在 &self 下调用。
    /// 但 search() 仍需 &mut self（VectorStore::search 需要），因此保持写锁。
    pub fn execute_graph_rag_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req
            .data
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| crate::error::PksError::ValidationError("the query field is required".into()))?;

        let top_k = req
            .data
            .get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(10)
            .min(10_000) as usize;

        let mut engines = self.graph_rag_engines().write().map_err(|e| {
            crate::error::PksError::Internal(format!("failed to acquire GraphRAG engine lock: {}", e))
        })?;

        let engine = engines.get_mut(&req.table).ok_or_else(|| {
            crate::error::PksError::ValidationError(format!(
                "table '{}' has not initialized GraphRAG; run graph_rag_insert first",
                req.table
            ))
        })?;

        // F4: 搜索前自动启用 GNN-RAG（GNN 多跳推理 + D-RAG 可微检索 + DIGRA 动态图索引）
        // 如果尚未启用 GNN-RAG，则自动初始化，使 search() 增加 GNN 检索作为第三路 RRF 融合
        if !engine.is_gnn_enabled() {
            let num_layers = req
                .data
                .get("gnn_layers")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .min(32) as usize;
            engine.enable_gnn_rag(num_layers)?;
            tracing::info!(table = %req.table, num_layers, "F4: GNN-RAG automatically enabled");
        }

        let results = engine.search(query, top_k)?;
        // A53: 提交搜索反馈，用 D-RAG 可微检索器更新文档权重
        let result_doc_ids: Vec<u64> = results.iter().map(|r| r.doc_id).collect();
        engine.feedback_search(&result_doc_ids, true);
        let result_count = results.len();
        let resp_value = build_graph_rag_search_response(&results);

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("results".into(), resp_value),
                ("total_found".into(), json!(result_count)),
                ("query".into(), json!(query)),
            ])],
            total: Some(result_count as u64),
            operation: "graph_rag_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 执行 GraphRAG 社区发现
    pub fn execute_graph_rag_communities(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut engines = self.graph_rag_engines().write().map_err(|e| {
            crate::error::PksError::Internal(format!("failed to acquire GraphRAG engine lock: {}", e))
        })?;

        let engine = engines.get_mut(&req.table).ok_or_else(|| {
            crate::error::PksError::ValidationError(format!(
                "table '{}' has not initialized GraphRAG; run graph_rag_insert first",
                req.table
            ))
        })?;

        let communities = engine.get_communities();
        let comm_count = communities.len();
        let resp_value = build_communities_response(&communities);

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("communities".into(), resp_value),
                ("total_communities".into(), json!(comm_count)),
            ])],
            total: Some(comm_count as u64),
            operation: "graph_rag_communities".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// GraphRAG 批量搜索（Atom — SIGMOD 2025 算子级批处理）
    ///
    /// 多个查询共享图遍历结果，减少重复计算
    pub fn execute_graph_rag_batch_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let queries = req
            .data
            .get("queries")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                crate::error::PksError::ValidationError("the queries array field is required".into())
            })?;

        tracing::info!("graph_rag batch_search: {} queries", queries.len());

        let top_k = req
            .data
            .get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(10)
            .min(10_000) as usize;

        let mut engines = self.graph_rag_engines().write().map_err(|e| {
            crate::error::PksError::Internal(format!("failed to acquire GraphRAG engine lock: {}", e))
        })?;

        let engine = engines.get_mut(&req.table).ok_or_else(|| {
            crate::error::PksError::ValidationError(format!(
                "table '{}' has not initialized GraphRAG",
                req.table
            ))
        })?;

        let mut all_results = Vec::with_capacity(queries.len());
        for q in queries {
            if let Some(query_str) = q.as_str() {
                // B85: 单个 query 搜索用 catch_unwind 包装，避免一个 query panic
                // 导致整个批量搜索中断、已构建的 responses 丢失（优雅降级）
                let search_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.search(query_str, top_k)
                }));
                match search_result {
                    Ok(Ok(results)) => {
                        let resp = build_graph_rag_search_response(&results);
                        all_results.push(json!({
                            "query": query_str,
                            "results": resp,
                            "count": results.len(),
                        }));
                    }
                    Ok(Err(e)) => {
                        tracing::error!(
                            error = %e,
                            query = query_str,
                            "B127: embedding failed for one query; error result recorded"
                        );
                        all_results.push(json!({
                            "query": query_str,
                            "results": [],
                            "count": 0,
                            "error": e.to_string()
                        }));
                    }
                    Err(_) => {
                        tracing::error!(
                            query = query_str,
                            "B85: search panicked for one query; that query was skipped"
                        );
                        all_results.push(json!({
                            "query": query_str,
                            "results": [],
                            "count": 0,
                            "error": "search panicked for this query"
                        }));
                    }
                }
            }
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("batch_results".into(), json!(all_results)),
                ("total_queries".into(), json!(queries.len())),
            ])],
            total: Some(all_results.len() as u64),
            operation: "graph_rag_batch_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

// ────────────────── 覆盖测试（校验路径）──────────────────

#[cfg(test)]
mod graph_rag_validation_tests {
    use crate::executor::DsqpExecutor;
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// insert：缺 content/text 参数 → Err 或 error 响应，不 panic
    #[test]
    fn insert_missing_content_no_panic() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::GraphRagInsert,
            table: "g".into(),
            data: json!({}),
            ..Default::default()
        };
        match exec.execute_graph_rag_insert(&req) {
            Err(_) => {}
            Ok(resp) => assert_eq!(resp.status, "error", "缺参应报错不静默"),
        }
    }

    /// search：未知图 + 缺参 → error 响应/Err，不 panic
    #[test]
    fn search_unknown_graph_no_panic() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::GraphRagSearch,
            table: "ghost".into(),
            query_text: Some("test query".into()),
            data: json!({}),
            ..Default::default()
        };
        let _ = exec.execute_graph_rag_search(&req);
    }
}
