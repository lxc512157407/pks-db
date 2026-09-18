//! GNN-RAG 图神经检索器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: GNN-RAG (ACL Findings 2025, UMN)
//! GNN 学习节点重要性，多跳推理 F1 提升 8.9-15.5%。

use std::collections::HashMap;

/// 图节点
#[derive(Debug, Clone)]
pub struct GraphNode {
    pub id: u64,
    pub embedding: Vec<f32>,
    pub label: String,
}

/// 图边
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub source: u64,
    pub target: u64,
    pub relation: String,
    pub weight: f32,
}

/// GNN 消息传递层
#[derive(Debug, Clone)]
pub struct GnnLayer {
    pub(crate) weight: f32,
    pub(crate) self_weight: f32,
}

impl Default for GnnLayer {
    fn default() -> Self {
        Self {
            weight: 0.5,
            self_weight: 0.5,
        }
    }
}

impl GnnLayer {
    /// 创建新的 GNN 层
    pub fn new() -> Self {
        Self::default()
    }

    /// 消息传递 + 聚合
    pub fn forward(&self, node_embeddings: &mut HashMap<u64, Vec<f32>>, edges: &[GraphEdge]) {
        let mut messages: HashMap<u64, Vec<f32>> = HashMap::new();

        for edge in edges {
            if let Some(source_emb) = node_embeddings.get(&edge.source) {
                let msg: Vec<f32> = source_emb
                    .iter()
                    .map(|&v| v * self.weight * edge.weight)
                    .collect();

                let entry = messages
                    .entry(edge.target)
                    .or_insert_with(|| vec![0.0; source_emb.len()]);
                for (e, m) in entry.iter_mut().zip(msg.iter()) {
                    *e += m;
                }
            }
        }

        for (node_id, msg) in messages {
            if let Some(emb) = node_embeddings.get_mut(&node_id) {
                for (e, m) in emb.iter_mut().zip(msg.iter()) {
                    *e = *e * self.self_weight + m;
                }
                let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 1e-10 {
                    for e in emb.iter_mut() {
                        *e /= norm;
                    }
                }
            }
        }
    }
}

/// GNN-RAG 图神经检索器
///
/// 多层 GNN 学习节点重要性，查询时只检索高重要性节点
pub struct GnnRagRetriever {
    pub(crate) num_layers: usize,
    pub(crate) layers: Vec<GnnLayer>,
    pub(crate) node_embeddings: HashMap<u64, Vec<f32>>,
    pub(crate) edges: Vec<GraphEdge>,
    pub(crate) importance_scores: HashMap<u64, f32>,
    /// 节点标签映射（读取 GraphNode.label 字段）
    pub(crate) node_labels: HashMap<u64, String>,
}

impl Default for GnnRagRetriever {
    fn default() -> Self {
        Self {
            num_layers: 2,
            layers: vec![GnnLayer::new(), GnnLayer::new()],
            node_embeddings: HashMap::new(),
            edges: Vec::new(),
            importance_scores: HashMap::new(),
            node_labels: HashMap::new(),
        }
    }
}

impl GnnRagRetriever {
    /// 创建新的检索器
    pub fn new(num_layers: usize) -> Self {
        Self {
            num_layers,
            layers: (0..num_layers).map(|_| GnnLayer::new()).collect(),
            ..Default::default()
        }
    }

    /// 添加节点
    pub fn add_node(&mut self, node: GraphNode) {
        self.node_embeddings.insert(node.id, node.embedding);
        // 读取并存储 label 字段
        self.node_labels.insert(node.id, node.label);
    }

    /// 添加边
    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.edges.push(edge);
    }

    /// 运行 GNN 消息传递
    pub fn run_gnn(&mut self) {
        for layer in &self.layers {
            layer.forward(&mut self.node_embeddings, &self.edges);
        }

        // 读取边关系类型，统计图结构多样性（读取 GraphEdge.relation 字段）
        let unique_relations: std::collections::HashSet<&str> =
            self.edges.iter().map(|e| e.relation.as_str()).collect();

        self.importance_scores.clear();
        for (&node_id, emb) in &self.node_embeddings {
            let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
            let degree = self
                .edges
                .iter()
                .filter(|e| e.source == node_id || e.target == node_id)
                .count() as f32;
            self.importance_scores
                .insert(node_id, norm * degree.ln_1p());
        }

        tracing::debug!(
            gnn_layers = self.num_layers,
            unique_relation_types = unique_relations.len(),
            edge_count = self.edges.len(),
            "GNN message passing completed, graph-structure statistics"
        );
    }

    /// 查询感知检索
    pub fn retrieve(&self, query: &[f32], top_k: usize) -> Vec<(u64, f32)> {
        let mut scored: Vec<(u64, f32)> = self
            .node_embeddings
            .iter()
            .filter_map(|(&id, emb)| {
                // BATCH16-🔴-9: 审计报告指出维度不匹配时相似度置 0 但重要性仍相乘，
                // 导致高重要性节点错误排名靠前。经源码核验：确实如此。
                // 修复：维度不匹配时通过 filter_map 跳过该节点（返回 None），不加入结果集。
                let sim = if query.len() != emb.len() {
                    tracing::warn!(
                        id,
                        query_dim = query.len(),
                        emb_dim = emb.len(),
                        "BATCH16-🔴-9: query vector and node embedding dimension mismatch, skipping that node"
                    );
                    None
                } else {
                    Some(cosine_similarity(query, emb))
                };
                let importance = self.importance_scores.get(&id).copied().unwrap_or(1.0);
                sim.map(|s| (id, s * importance))
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);

        // 读取节点标签，输出检索结果上下文（读取 GraphNode.label 字段）
        for &(id, score) in &scored {
            let label = self
                .node_labels
                .get(&id)
                .map(|s| s.as_str())
                .unwrap_or("unknown");
            tracing::debug!(
                node_id = id,
                score,
                label = %label,
                "GNN-RAG retrieval results"
            );
        }

        scored
    }
}

pub(crate) fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a > 0.0 && norm_b > 0.0 {
        dot / (norm_a * norm_b)
    } else {
        0.0
    }
}

#[cfg(test)]
mod retriever_tests {
    use super::*;

    fn node(id: u64, emb: &[f32], label: &str) -> GraphNode {
        GraphNode {
            id,
            embedding: emb.to_vec(),
            label: label.into(),
        }
    }

    fn edge(source: u64, target: u64, relation: &str, weight: f32) -> GraphEdge {
        GraphEdge {
            source,
            target,
            relation: relation.into(),
            weight,
        }
    }

    #[test]
    fn gnn_forward_message_passing_normalizes() {
        let mut layer = GnnLayer::new();
        let mut embs = HashMap::new();
        embs.insert(1u64, vec![1.0, 0.0]);
        embs.insert(2u64, vec![0.0, 1.0]);
        let edges = [edge(1, 2, "rel", 1.0)];

        layer.forward(&mut embs, &edges);

        // 节点 2 收到节点 1 的消息后仍应保持单位范数（forward 内部 L2 归一化）
        let emb2 = &embs[&2];
        let norm: f32 = emb2.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "norm={norm}");
    }

    #[test]
    fn gnn_forward_zero_norm_no_nan() {
        // 全零嵌入 + 自环边：归一化分支 norm<=1e-10 必须跳过除法，不得产生 NaN
        let mut layer = GnnLayer::new();
        let mut embs = HashMap::new();
        embs.insert(7u64, vec![0.0, 0.0, 0.0]);
        let edges = [edge(7, 7, "self", 2.0)];

        layer.forward(&mut embs, &edges);

        assert!(embs[&7].iter().all(|v| v.is_finite()));
    }

    #[test]
    fn gnn_forward_missing_source_node_noop() {
        // 边指向不存在的源节点：消息被丢弃，目标嵌入不变
        let mut layer = GnnLayer::new();
        let mut embs = HashMap::new();
        embs.insert(2u64, vec![0.6, 0.8]);
        let edges = [edge(99, 2, "dangling", 1.0)];

        layer.forward(&mut embs, &edges);

        assert_eq!(embs[&2], vec![0.6, 0.8]);
    }

    #[test]
    fn run_gnn_importance_scores_degree_weighted() {
        let mut r = GnnRagRetriever::new(2);
        r.add_node(node(1, &[1.0, 0.0], "a"));
        r.add_node(node(2, &[0.0, 1.0], "b"));
        r.add_node(node(3, &[1.0, 1.0], "c"));
        r.add_edge(edge(1, 2, "r1", 1.0));
        r.add_edge(edge(1, 3, "r2", 1.0));
        r.add_edge(edge(2, 3, "r3", 1.0));

        r.run_gnn();

        // 度越高的节点重要性越高：node1/node3 度 2，node2 度 2——三节点成环则度相等，
        // 改用非对称图：node1 度 2（两条出边），node2/node3 度 1
        let mut r2 = GnnRagRetriever::new(1);
        r2.add_node(node(1, &[1.0, 0.0], "a"));
        r2.add_node(node(2, &[0.0, 1.0], "b"));
        r2.add_node(node(3, &[1.0, 1.0], "c"));
        r2.add_edge(edge(1, 2, "r1", 1.0));
        r2.add_edge(edge(1, 3, "r2", 1.0));
        r2.run_gnn();

        let imp = &r2.importance_scores;
        assert!(imp.contains_key(&1) && imp.contains_key(&2) && imp.contains_key(&3));
        assert!(
            imp[&1] > imp[&2] && imp[&1] > imp[&3],
            "degree-2 node must outrank degree-1: {imp:?}"
        );
    }

    #[test]
    fn retrieve_ranks_by_similarity_times_importance() {
        let mut r = GnnRagRetriever::new(1);
        r.add_node(node(1, &[1.0, 0.0], "near"));
        r.add_node(node(2, &[0.0, 1.0], "far"));
        r.add_edge(edge(1, 2, "r", 1.0));
        r.run_gnn();

        let hits = r.retrieve(&[1.0, 0.0], 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, 1, "query parallel to node1 must rank first: {hits:?}");
    }

    #[test]
    fn retrieve_skips_dimension_mismatch_node() {
        // BATCH16-🔴-9 契约：维度不匹配节点被跳过（不进结果集），不是相似度置 0
        let mut r = GnnRagRetriever::new(1);
        r.add_node(node(1, &[1.0, 0.0], "ok"));
        r.add_node(node(2, &[1.0, 0.0, 0.0], "dim3"));
        r.run_gnn();

        let hits = r.retrieve(&[1.0, 0.0], 10);
        assert_eq!(hits.len(), 1, "mismatched node must be excluded: {hits:?}");
        assert_eq!(hits[0].0, 1);
    }

    #[test]
    fn retrieve_empty_graph_returns_empty() {
        let r = GnnRagRetriever::new(3);
        assert!(r.retrieve(&[1.0], 5).is_empty());
    }

    #[test]
    fn retrieve_top_k_truncates() {
        let mut r = GnnRagRetriever::new(1);
        for i in 0..8u64 {
            r.add_node(node(i, &[i as f32, 1.0], "n"));
        }
        r.run_gnn();

        let hits = r.retrieve(&[8.0, 1.0], 3);
        assert_eq!(hits.len(), 3);
    }

    #[test]
    fn cosine_similarity_contract() {
        let _ = GnnLayer::default();
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!((cosine_similarity(&[1.0, 0.0], &[0.0, 1.0])).abs() < 1e-6);
        assert!((cosine_similarity(&[1.0, 0.0], &[-1.0, 0.0]) + 1.0).abs() < 1e-6);
        // 零向量保护：norm<=0 返回 0 不除零
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0, 1.0], &[0.0, 0.0]), 0.0);
    }

    #[test]
    fn default_retriever_two_layers() {
        let d = GnnRagRetriever::default();
        assert_eq!(d.num_layers, 2);
        assert_eq!(d.layers.len(), 2);
        assert!(d.node_embeddings.is_empty() && d.edges.is_empty());
        assert!(d.importance_scores.is_empty() && d.node_labels.is_empty());
    }
}
