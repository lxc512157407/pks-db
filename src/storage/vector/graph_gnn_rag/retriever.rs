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
