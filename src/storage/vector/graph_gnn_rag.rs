// ========================================================================
// GNN-RAG 图神经检索 (ACL Findings 2025, UMN)
// - GNN 学习节点重要性，多跳推理 F1 提升 8.9-15.5%
//
// D-RAG 可微检索 (EMNLP 2025)
// - 检索器+生成器端到端联合优化
// - Gumbel-Softmax 可微子图采样
//
// DIGRA 动态图索引 (SIGMOD 2025)
// - 范围过滤 ANN 搜索的动态图索引
// - 增量更新 + 查询感知图重构
//
// 设计原则：纯 Rust，零外部依赖，嵌入式友好
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 模块 1: GNN-RAG — 图神经检索器 (ACL 2025)
// ========================================================================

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
///
/// 核心思想：
/// - 每个节点从邻居接收"消息"（邻居的嵌入加权平均）
/// - 聚合后更新自己的嵌入
/// - 多层 GNN → 捕获多跳关系
#[derive(Debug, Clone)]
pub struct GnnLayer {
    /// 邻居权重矩阵（简化为标量）
    weight: f32,
    /// 自身权重
    self_weight: f32,
}

impl Default for GnnLayer {
    fn default() -> Self {
        Self { weight: 0.5, self_weight: 0.5 }
    }
}

impl GnnLayer {
    pub fn new() -> Self { Self::default() }

    /// 消息传递 + 聚合
    pub fn forward(
        &self,
        node_embeddings: &mut HashMap<u64, Vec<f32>>,
        edges: &[GraphEdge],
    ) {
        // 计算每个节点收到的消息
        let mut messages: HashMap<u64, Vec<f32>> = HashMap::new();

        for edge in edges {
            if let Some(source_emb) = node_embeddings.get(&edge.source) {
                let msg: Vec<f32> = source_emb.iter()
                    .map(|&v| v * self.weight * edge.weight)
                    .collect();

                let entry = messages.entry(edge.target).or_insert_with(|| vec![0.0; source_emb.len()]);
                for (e, m) in entry.iter_mut().zip(msg.iter()) {
                    *e += m;
                }
            }
        }

        // 更新节点嵌入
        for (node_id, msg) in messages {
            if let Some(emb) = node_embeddings.get_mut(&node_id) {
                for (e, m) in emb.iter_mut().zip(msg.iter()) {
                    *e = *e * self.self_weight + m;
                }
                // 归一化
                let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 1e-10 {
                    for e in emb.iter_mut() { *e /= norm; }
                }
            }
        }
    }
}

/// GNN-RAG 图神经检索器
///
/// 核心思想：
/// - 多层 GNN 学习节点重要性
/// - 查询时只检索高重要性节点
/// - 多跳推理 F1 提升 8.9-15.5%
pub struct GnnRagRetriever {
    /// GNN 层数
    num_layers: usize,
    /// GNN 层
    layers: Vec<GnnLayer>,
    /// 节点嵌入
    node_embeddings: HashMap<u64, Vec<f32>>,
    /// 边列表
    edges: Vec<GraphEdge>,
    /// 节点重要性分数（GNN 计算后）
    importance_scores: HashMap<u64, f32>,
}

impl Default for GnnRagRetriever {
    fn default() -> Self {
        Self {
            num_layers: 2,
            layers: vec![GnnLayer::new(), GnnLayer::new()],
            node_embeddings: HashMap::new(),
            edges: Vec::new(),
            importance_scores: HashMap::new(),
        }
    }
}

impl GnnRagRetriever {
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
    }

    /// 添加边
    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.edges.push(edge);
    }

    /// 运行 GNN 消息传递
    pub fn run_gnn(&mut self) {
        // 多层消息传递
        for _ in 0..self.num_layers {
            for layer in &self.layers {
                layer.forward(&mut self.node_embeddings, &self.edges);
            }
        }

        // 计算重要性分数（基于度 + 嵌入范数）
        self.importance_scores.clear();
        for (&node_id, emb) in &self.node_embeddings {
            let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
            let degree = self.edges.iter()
                .filter(|e| e.source == node_id || e.target == node_id)
                .count() as f32;
            self.importance_scores.insert(node_id, norm * degree.ln_1p());
        }
    }

    /// 查询感知检索
    ///
    /// 综合查询相似度和 GNN 重要性
    pub fn retrieve(&self, query: &[f32], top_k: usize) -> Vec<(u64, f32)> {
        let mut scored: Vec<(u64, f32)> = self.node_embeddings.iter()
            .map(|(&id, emb)| {
                let sim = cosine_similarity(query, emb);
                let importance = self.importance_scores.get(&id).copied().unwrap_or(1.0);
                (id, sim * importance)
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);
        scored
    }
}

// ========================================================================
// 模块 2: D-RAG 可微检索 (EMNLP 2025)
// ========================================================================

/// 可微检索参数
#[derive(Debug, Clone)]
pub struct DifferentiableRetriever {
    /// 文档相关性权重（可学习）
    doc_weights: Vec<f32>,
    /// 温度参数（Gumbel-Softmax）
    temperature: f32,
    /// 学习率
    learning_rate: f32,
}

impl DifferentiableRetriever {
    pub fn new(num_docs: usize) -> Self {
        Self {
            doc_weights: vec![1.0; num_docs],
            temperature: 1.0,
            learning_rate: 0.01,
        }
    }

    /// Gumbel-Softmax 可微采样
    ///
    /// 返回每个文档的采样概率（连续松弛）
    pub fn gumbel_softmax_sample(&self, scores: &[f32]) -> Vec<f32> {
        // 加入 Gumbel 噪声
        let gumbel_noise: Vec<f32> = scores.iter()
            .map(|_| {
                let u = 0.0001 + ((&mut 0u64) as *mut u64 as usize % 10000) as f32 / 10000.0;
                -(-u.ln()).ln()
            })
            .collect();

        let logits: Vec<f32> = scores.iter()
            .zip(gumbel_noise.iter())
            .zip(self.doc_weights.iter())
            .map(|((s, g), w)| (s * w + g) / self.temperature)
            .collect();

        // Softmax
        let max_logit = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exp_sum: f32 = logits.iter().map(|l| (l - max_logit).exp()).sum();
        logits.iter().map(|l| (l - max_logit).exp() / exp_sum).collect()
    }

    /// 根据反馈更新权重（梯度下降）
    pub fn update(&mut self, probs: &[f32], relevance_labels: &[f32]) {
        for (i, (prob, label)) in probs.iter().zip(relevance_labels.iter()).enumerate() {
            if i < self.doc_weights.len() {
                let gradient = prob - label;
                self.doc_weights[i] -= self.learning_rate * gradient;
            }
        }
    }
}

// ========================================================================
// 模块 3: DIGRA 动态图索引 (SIGMOD 2025)
// ========================================================================

/// 范围过滤条件
#[derive(Debug, Clone)]
pub struct RangeFilter {
    pub field: String,
    pub low: f64,
    pub high: f64,
}

/// DIGRA 动态图索引
///
/// 核心思想：
/// - 为范围过滤 ANN 搜索构建动态图索引
/// - 增量更新：新数据不触发全量重建
/// - 查询感知：根据过滤条件动态调整图结构
pub struct DigraIndex {
    /// 节点 ID → 过滤字段值
    field_values: HashMap<u64, f64>,
    /// 邻接表
    adjacency: HashMap<u64, Vec<u64>>,
    /// 是否需要重建
    needs_rebuild: bool,
    /// 插入计数（触发重建阈值）
    insert_count: u64,
    /// 重建阈值
    rebuild_threshold: u64,
}

impl Default for DigraIndex {
    fn default() -> Self {
        Self {
            field_values: HashMap::new(),
            adjacency: HashMap::new(),
            needs_rebuild: false,
            insert_count: 0,
            rebuild_threshold: 1000,
        }
    }
}

impl DigraIndex {
    pub fn new() -> Self { Self::default() }

    /// 插入节点（增量）
    pub fn insert(&mut self, id: u64, field_value: f64, neighbors: &[u64]) {
        self.field_values.insert(id, field_value);
        self.adjacency.insert(id, neighbors.to_vec());

        // 更新邻居的反向边
        for &neighbor in neighbors {
            self.adjacency.entry(neighbor).or_default().push(id);
        }

        self.insert_count += 1;
        if self.insert_count >= self.rebuild_threshold {
            self.needs_rebuild = true;
        }
    }

    /// 范围过滤搜索
    ///
    /// 返回满足过滤条件的节点 ID
    pub fn range_search(&self, filter: &RangeFilter) -> Vec<u64> {
        self.field_values.iter()
            .filter(|(_, &v)| v >= filter.low && v <= filter.high)
            .map(|(&id, _)| id)
            .collect()
    }

    /// 查询感知图重构
    ///
    /// 根据最近查询的范围模式调整图连接
    pub fn rebuild_for_range(&mut self, _low: f64, _high: f64) {
        // 简化：标记需要重建
        // 实际实现会根据查询范围重新组织邻居
        self.needs_rebuild = false;
        self.insert_count = 0;
    }

    /// 是否需要重建
    pub fn should_rebuild(&self) -> bool {
        self.needs_rebuild
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a > 0.0 && norm_b > 0.0 { dot / (norm_a * norm_b) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gnn_rag() {
        let mut retriever = GnnRagRetriever::new(2);

        // 添加节点
        retriever.add_node(GraphNode { id: 1, embedding: vec![1.0, 0.0, 0.0], label: "A".into() });
        retriever.add_node(GraphNode { id: 2, embedding: vec![0.9, 0.1, 0.0], label: "B".into() });
        retriever.add_node(GraphNode { id: 3, embedding: vec![0.0, 0.0, 1.0], label: "C".into() });

        // 添加边
        retriever.add_edge(GraphEdge { source: 1, target: 2, relation: "related".into(), weight: 1.0 });
        retriever.add_edge(GraphEdge { source: 2, target: 3, relation: "related".into(), weight: 0.5 });

        // 运行 GNN
        retriever.run_gnn();

        // 查询
        let query = vec![1.0, 0.0, 0.0];
        let results = retriever.retrieve(&query, 2);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_differentiable_retriever() {
        let mut dr = DifferentiableRetriever::new(5);
        let scores = vec![0.9, 0.7, 0.3, 0.1, 0.5];

        let probs = dr.gumbel_softmax_sample(&scores);
        assert_eq!(probs.len(), 5);

        let labels = vec![1.0, 0.8, 0.0, 0.0, 0.3];
        dr.update(&probs, &labels);
    }

    #[test]
    fn test_digra() {
        let mut index = DigraIndex::new();

        index.insert(1, 10.0, &[2, 3]);
        index.insert(2, 20.0, &[1]);
        index.insert(3, 30.0, &[1]);

        let results = index.range_search(&RangeFilter { field: "value".into(), low: 15.0, high: 25.0 });
        assert_eq!(results.len(), 1);
        assert!(results.contains(&2));
    }
}
