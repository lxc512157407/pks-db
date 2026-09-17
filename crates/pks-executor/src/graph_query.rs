//! GraphStore 原生图查询执行器 — v3.9 统一图查询入口
//!
//! [KG-plan Phase 5] 四个 GraphStore 原生 DSQP 操作的执行器实现：
//!   - `GraphMatch`       — Cypher 子集模式匹配
//!   - `GraphKhop`        — K-hop 邻居展开
//!   - `GraphShortestPath`— 最短路径
//!   - `GraphPageRank`    — PageRank 中心性
//!
//! 数据来源：KgManager 管理的 KnowledgeGraph（内部已使用 GraphStore CSR）。
//! 查询通过 KnowledgeGraph 的 graph() 方法直接访问 GraphStore。

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::error::{PksError, PksResult};
use crate::protocol::response_error_code::DsqpErrorCode;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::graph_store::parse_cypher;

use super::state::DsqpExecutor;

impl DsqpExecutor {
    // ──────────────────────────────────────────────────────────
    // GraphMatch — Cypher 子集模式匹配
    // ──────────────────────────────────────────────────────────

    /// 执行 Cypher 子集图模式匹配
    ///
    /// # 参数（通过 DsqpRequest）
    /// - `query_text`: Cypher 查询字符串，如 `MATCH (a)-[:KNOWS]->(b) RETURN b`
    pub fn execute_graph_match(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let cypher = req
            .query_text
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("GraphMatch requires the query_text parameter".into()))?;

        let pattern = parse_cypher(cypher).map_err(PksError::ValidationError)?;

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_match".into(),
                    table: req.table.clone(),
                    error: Some(format!("knowledge graph '{}' not found", req.table)),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                    ..Default::default()
                });
            }
        };

        let store = graph.graph();
        let results = store.match_pattern(&pattern);

        let data: Vec<HashMap<String, Value>> = results
            .iter()
            .map(|r| {
                let mut row = HashMap::new();
                for ret in &pattern.returns {
                    let var = ret.split('.').next().unwrap_or(ret);
                    if let Some(val) = r.get(var) {
                        row.insert(var.to_string(), json!(val));
                    }
                }
                row
            })
            .collect();

        let count = data.len();

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "graph_match".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    // ──────────────────────────────────────────────────────────
    // GraphKhop — K-hop 邻居展开
    // ──────────────────────────────────────────────────────────

    /// 执行 K-hop 邻居展开（BFS）
    ///
    /// # 参数
    /// - `node`: 起始节点（实体名）
    /// - `max_depth`: K 跳深度
    /// - `predicates`: 可选谓词过滤（单个谓词字符串）
    pub fn execute_graph_khop(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let node = req
            .node
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("GraphKhop requires the node parameter".into()))?;

        let k = req.max_depth.unwrap_or(1);

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_khop".into(),
                    table: req.table.clone(),
                    error: Some(format!("knowledge graph '{}' not found", req.table)),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                    ..Default::default()
                });
            }
        };

        let store = graph.graph();

        let start_vid = match store.find_vertex_by_label(node) {
            Some(vid) => vid,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_khop".into(),
                    table: req.table.clone(),
                    error: Some(format!("node '{}' not found", node)),
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        // k_hop 接受 Option<&str> 边过滤（单个谓词）
        let edge_filter = req.predicates.as_deref();

        let reached = store.k_hop(start_vid, k, edge_filter);

        let data: Vec<HashMap<String, Value>> = reached
            .iter()
            .filter_map(|vid| {
                store
                    .vertex_label(*vid)
                    .map(|label| HashMap::from([("node".into(), json!(label))]))
            })
            .collect();

        let count = data.len();

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "graph_khop".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    // ──────────────────────────────────────────────────────────
    // GraphShortestPath — 最短路径
    // ──────────────────────────────────────────────────────────

    /// 执行最短路径查询（无权 BFS）
    ///
    /// # 参数
    /// - `src`: 源节点
    /// - `dst`: 目标节点
    pub fn execute_graph_shortest_path(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let src = req
            .src
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("GraphShortestPath requires the src parameter".into()))?;

        let dst = req
            .dst
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("GraphShortestPath requires the dst parameter".into()))?;

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_shortest_path".into(),
                    table: req.table.clone(),
                    error: Some(format!("knowledge graph '{}' not found", req.table)),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                    ..Default::default()
                });
            }
        };

        let store = graph.graph();

        let src_vid = match store.find_vertex_by_label(src) {
            Some(vid) => vid,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_shortest_path".into(),
                    table: req.table.clone(),
                    error: Some(format!("source node '{}' not found", src)),
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        let dst_vid = match store.find_vertex_by_label(dst) {
            Some(vid) => vid,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_shortest_path".into(),
                    table: req.table.clone(),
                    error: Some(format!("target node '{}' not found", dst)),
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        let path = store.shortest_path(src_vid, dst_vid);

        match path {
            Some(vids) => {
                let path_labels: Vec<Value> = vids
                    .iter()
                    .filter_map(|vid| store.vertex_label(*vid).map(|s| json!(s)))
                    .collect();

                let data: Vec<HashMap<String, Value>> = vec![HashMap::from([
                    ("path".into(), json!(path_labels)),
                    ("hop_count".into(), json!(vids.len().saturating_sub(1))),
                ])];

                Ok(DsqpResponse {
                    status: "success".into(),
                    data,
                    total: Some(1),
                    operation: "graph_shortest_path".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                })
            }
            None => Ok(DsqpResponse {
                status: "success".into(),
                data: vec![],
                total: Some(0),
                operation: "graph_shortest_path".into(),
                table: req.table.clone(),
                error: Some(format!("{} → {} unreachable", src, dst)),
                error_code: None,
                ..Default::default()
            }),
        }
    }

    // ──────────────────────────────────────────────────────────
    // GraphPageRank — PageRank 中心性
    // ──────────────────────────────────────────────────────────

    /// 执行 PageRank 算法
    ///
    /// # 参数
    /// - `top_k`: 返回 Top-K 节点（默认 10）
    /// - `max_depth`: 最大迭代轮次（默认 100）
    pub fn execute_graph_pagerank(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let top_k = req.top_k.unwrap_or(10);
        let max_iter = req.max_depth.unwrap_or(100);

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_pagerank".into(),
                    table: req.table.clone(),
                    error: Some(format!("knowledge graph '{}' not found", req.table)),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                    ..Default::default()
                });
            }
        };

        let store = graph.graph();

        let scores = store.pagerank(max_iter, 0.85);

        let mut ranked = scores;
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let data: Vec<HashMap<String, Value>> = ranked
            .into_iter()
            .take(top_k)
            .filter_map(|(vid, score)| {
                store.vertex_label(vid).map(|label| {
                    HashMap::from([
                        ("node".into(), json!(label)),
                        ("pagerank".into(), json!(format!("{:.6}", score))),
                    ])
                })
            })
            .collect();

        let count = data.len();

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "graph_pagerank".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

// ────────────────── 覆盖测试（校验/未知图路径）──────────────────

#[cfg(test)]
mod graph_query_validation_tests {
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

    /// 缺 query_text → ValidationError
    #[test]
    fn match_requires_query_text() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::GraphMatch,
            table: "g".into(),
            data: json!({}),
            ..Default::default()
        };
        let err = exec.execute_graph_match(&req).unwrap_err();
        assert!(err.to_string().contains("query_text"));
    }

    /// 未知图：error 响应（TableNotFound）而非 panic
    #[test]
    fn match_unknown_graph_error_response() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::GraphMatch,
            table: "ghost".into(),
            query_text: Some("MATCH (n) RETURN n".into()),
            data: json!({}),
            ..Default::default()
        };
        let resp = exec.execute_graph_match(&req).unwrap();
        assert_eq!(resp.status, "error");
        assert!(resp.error.unwrap().contains("not found"));
    }

    /// khop：缺 query_text 拒绝（同族校验）
    #[test]
    fn khop_requires_query_text() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::GraphKhop,
            table: "g".into(),
            data: json!({}),
            ..Default::default()
        };
        let result = exec.execute_graph_khop(&req);
        // 缺参 → Err 或 error 响应，不 panic 即可
        match result {
            Err(e) => assert!(e.to_string().len() > 0),
            Ok(resp) => assert_eq!(resp.status, "error"),
        }
    }
}
