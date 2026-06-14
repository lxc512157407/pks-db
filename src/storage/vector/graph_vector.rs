/// 图+向量融合搜索 (TigerVector — SIGMOD 2025)
///
/// 在 GraphRAG 中原生支持向量搜索，扩展图查询语义:
/// - 图关系过滤 + 向量相似度融合
/// - embedding 类型扩展: 图节点可携带向量属性
/// - 混合查询: (graph_pattern) → (vector_similarity) → (rerank)
///
/// TigerVector 核心思想:
/// 1. 图数据库内原生向量索引（不依赖外部向量库）
/// 2. GSQL 扩展 embedding 类型，支持向量相似度 JOIN
/// 3. 图遍历 + 向量搜索混合执行计划
use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// 图节点类型
#[derive(Debug, Clone)]
pub struct GraphVectorNode {
    /// 节点 ID
    pub id: VectorId,
    /// 节点标签（类型）
    pub label: String,
    /// 向量嵌入
    pub embedding: Vec<f32>,
    /// 属性
    pub properties: HashMap<String, String>,
}

/// 图边类型
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub source: VectorId,
    pub target: VectorId,
    pub label: String,
    pub weight: f32,
}

/// 混合查询条件
#[derive(Debug, Clone)]
pub struct HybridQuery {
    /// 查询向量
    pub query_vector: Vec<f32>,
    /// 图过滤条件: 节点必须匹配的标签
    pub label_filter: Option<String>,
    /// 图过滤条件: 起始节点 ID（图遍历起点）
    pub start_node: Option<VectorId>,
    /// 图遍历最大深度
    pub max_depth: usize,
    /// 向量搜索返回数量
    pub k: usize,
    /// 图距离权重（0.0 = 纯向量搜索, 1.0 = 纯图搜索）
    pub graph_weight: f32,
    /// 距离度量
    pub metric: DistanceMetric,
}

/// 混合搜索结果
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: VectorId,
    /// 向量相似度分数
    pub vector_score: f32,
    /// 图距离分数（归一化）
    pub graph_score: f32,
    /// 融合分数
    pub combined_score: f32,
    /// 图路径
    pub path: Vec<VectorId>,
}

/// 图+向量融合索引
pub struct GraphVectorIndex {
    /// 图节点
    nodes: HashMap<VectorId, GraphVectorNode>,
    /// 邻接表: node_id → [(target_id, edge_label, weight)]
    adjacency: HashMap<VectorId, Vec<(VectorId, String, f32)>>,
    /// 距离度量
    metric: DistanceMetric,
    /// 维度
    dim: usize,
}

impl GraphVectorIndex {
    pub fn new(dim: usize, metric: DistanceMetric) -> Self {
        Self {
            nodes: HashMap::new(),
            adjacency: HashMap::new(),
            metric,
            dim,
        }
    }

    /// 添加图节点（带向量）
    pub fn add_node(&mut self, node: GraphVectorNode) {
        if node.embedding.len() == self.dim {
            self.nodes.insert(node.id, node);
        }
    }

    /// 添加边
    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.adjacency.entry(edge.source).or_default()
            .push((edge.target, edge.label.clone(), edge.weight));
        // 无向图：双向
        self.adjacency.entry(edge.target).or_default()
            .push((edge.source, edge.label, edge.weight));
    }

    /// TigerVector 混合搜索
    ///
    /// 融合图遍历 + 向量相似度:
    /// 1. 从 start_node 开始 BFS/DFS 图遍历
    /// 2. 计算每个可达节点的向量相似度
    /// 3. 融合图距离和向量距离得到最终排名
    pub fn hybrid_search(&self, query: &HybridQuery) -> Vec<HybridResult> {
        let mut candidates: HashMap<VectorId, (f32, Vec<VectorId>)> = HashMap::new();

        // 步骤 1: 图遍历（如果指定了起始节点）
        if let Some(start) = query.start_node {
            let mut visited = HashMap::new();
            let mut queue = vec![(start, 0usize, vec![start])];

            while let Some((node_id, depth, path)) = queue.pop() {
                if depth > query.max_depth { continue; }
                if visited.contains_key(&node_id) { continue; }
                visited.insert(node_id, depth);

                // 检查标签过滤
                if let Some(ref label) = query.label_filter {
                    if let Some(node) = self.nodes.get(&node_id) {
                        if node.label != *label { continue; }
                    }
                }

                // 记录图距离
                candidates.insert(node_id, (depth as f32, path.clone()));

                // 扩展邻居
                if let Some(neighbors) = self.adjacency.get(&node_id) {
                    for &(target, _, _) in neighbors {
                        if !visited.contains_key(&target) {
                            let mut new_path = path.clone();
                            new_path.push(target);
                            queue.push((target, depth + 1, new_path));
                        }
                    }
                }
            }
        }

        // 步骤 2: 向量搜索（所有节点或图遍历结果）
        let search_nodes: Vec<VectorId> = if candidates.is_empty() {
            // 无图遍历: 搜索所有节点
            self.nodes.keys().copied().collect()
        } else {
            // 有图遍历: 只搜索可达节点
            candidates.keys().copied().collect()
        };

        let mut results = Vec::new();

        for &node_id in &search_nodes {
            if let Some(node) = self.nodes.get(&node_id) {
                // 标签过滤
                if let Some(ref label) = query.label_filter {
                    if node.label != *label { continue; }
                }

                let vec_dist = distance(&query.query_vector, &node.embedding, self.metric);

                let (graph_dist, path) = candidates.get(&node_id)
                    .cloned()
                    .unwrap_or((f32::MAX, vec![node_id]));

                // 归一化分数: 距离越小越好 → 分数越大越好
                let max_graph_dist = query.max_depth as f32;
                let vector_score = 1.0 / (1.0 + vec_dist);
                let graph_score = 1.0 / (1.0 + graph_dist / max_graph_dist.max(1.0));

                // 融合分数
                let combined = (1.0 - query.graph_weight) * vector_score
                    + query.graph_weight * graph_score;

                results.push(HybridResult {
                    id: node_id,
                    vector_score,
                    graph_score,
                    combined_score: combined,
                    path,
                });
            }
        }

        // 按 combined_score 降序排序
        results.sort_by(|a, b| b.combined_score.partial_cmp(&a.combined_score).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(query.k);

        results
    }

    /// 纯向量搜索（无图遍历）
    ///
    /// 大规模数据（>1000 节点）时使用 rayon 并行计算 + 部分排序（select_nth_unstable），
    /// 避免全排序的 O(n log n) 开销，降为 O(n) 平均。
    pub fn vector_search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let n = self.nodes.len();
        if n > 1000 {
            // 大规模时使用 rayon 并行计算
            use rayon::prelude::*;
            let mut scored: Vec<(VectorId, f32)> = self.nodes
                .par_iter()
                .map(|(&id, node)| (id, distance(query, &node.embedding, self.metric)))
                .collect();
            // 部分排序：只需要 top-k，不需要全排序
            let pivot = k.min(scored.len().saturating_sub(1));
            scored.select_nth_unstable_by(pivot, |a, b| {
                a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
            });
            scored.truncate(k);
            scored
        } else {
            // 小规模直接扫描
            let mut scored: Vec<(VectorId, f32)> = self.nodes
                .iter()
                .map(|(&id, node)| (id, distance(query, &node.embedding, self.metric)))
                .collect();
            scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(k);
            scored
        }
    }

    /// 图+向量 JOIN: 两个标签之间的语义关联
    pub fn semantic_join(
        &self,
        label_a: &str,
        label_b: &str,
        threshold: f32,
    ) -> Vec<(VectorId, VectorId, f32)> {
        let nodes_a: Vec<&GraphVectorNode> = self.nodes.values()
            .filter(|n| n.label == label_a)
            .collect();
        let nodes_b: Vec<&GraphVectorNode> = self.nodes.values()
            .filter(|n| n.label == label_b)
            .collect();

        let mut matches = Vec::new();
        for na in &nodes_a {
            for nb in &nodes_b {
                let dist = distance(&na.embedding, &nb.embedding, self.metric);
                if dist <= threshold {
                    matches.push((na.id, nb.id, dist));
                }
            }
        }
        matches.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        matches
    }

    /// 索引统计
    pub fn stats(&self) -> GraphVectorStats {
        GraphVectorStats {
            node_count: self.nodes.len(),
            edge_count: self.adjacency.values().map(|v| v.len()).sum::<usize>() / 2,
            labels: self.nodes.values().map(|n| n.label.clone()).collect(),
        }
    }
}

/// 图向量索引统计
#[derive(Debug, Clone)]
pub struct GraphVectorStats {
    pub node_count: usize,
    pub edge_count: usize,
    pub labels: Vec<String>,
}
