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

use serde_json::{json, Value};

use crate::error::{PksError, PksResult};
use crate::protocol::response_error_code::DsqpErrorCode;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::graph_store::{format_results, parse_cypher};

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
            .ok_or_else(|| PksError::ValidationError("GraphMatch 需要 query_text 参数".into()))?;

        let pattern = parse_cypher(cypher).map_err(PksError::ValidationError)?;

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_match".into(),
                    table: req.table.clone(),
                    error: Some(format!("知识图谱 '{}' 不存在", req.table)),
                    error_code: Some(DsqpErrorCode::TableNotFound),
                    ..Default::default()
                });
            }
        };

        let store = graph.graph();
        let results = store.match_pattern(&pattern);
        let formatted = format_results(&results, &pattern.returns);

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
            error: Some(format!("匹配 {} 行\n{}", count, formatted)),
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
            .ok_or_else(|| PksError::ValidationError("GraphKhop 需要 node 参数".into()))?;

        let k = req.max_depth.unwrap_or(1);

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_khop".into(),
                    table: req.table.clone(),
                    error: Some(format!("知识图谱 '{}' 不存在", req.table)),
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
                    error: Some(format!("节点 '{}' 不存在", node)),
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
                store.vertex_label(*vid).map(|label| {
                    HashMap::from([("node".into(), json!(label))])
                })
            })
            .collect();

        let count = data.len();

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "graph_khop".into(),
            table: req.table.clone(),
            error: Some(format!("从 '{}' 展开 {} 跳，到达 {} 个节点", node, k, count)),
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
            .ok_or_else(|| PksError::ValidationError("GraphShortestPath 需要 src 参数".into()))?;

        let dst = req
            .dst
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("GraphShortestPath 需要 dst 参数".into()))?;

        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_shortest_path".into(),
                    table: req.table.clone(),
                    error: Some(format!("知识图谱 '{}' 不存在", req.table)),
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
                    error: Some(format!("源节点 '{}' 不存在", src)),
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
                    error: Some(format!("目标节点 '{}' 不存在", dst)),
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
                    error: Some(format!(
                        "最短路径：{} → {}（{} 跳）",
                        src,
                        dst,
                        vids.len().saturating_sub(1)
                    )),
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
                error: Some(format!("{} → {} 不可达", src, dst)),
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
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;

        let graph = match graphs.get(&req.table) {
            Some(g) => g,
            None => {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "graph_pagerank".into(),
                    table: req.table.clone(),
                    error: Some(format!("知识图谱 '{}' 不存在", req.table)),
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
            error: Some(format!("PageRank Top-{}（{} 次迭代）", count, max_iter)),
            error_code: None,
            ..Default::default()
        })
    }
}
