//! 实现成熟度: [Partial]
/// 图+向量融合搜索 (TigerVector — SIGMOD 2025)
///
/// 融合图遍历与向量相似度搜索，支持标签过滤、混合评分和 LSH ANN 加速。
mod graph_vector_helpers;

use std::collections::HashMap;

use super::distance::DistanceMetric;
use super::hnsw::VectorId;
use graph_vector_helpers::{
    binary_search_join, collect_lsh_candidates, finite_distance, graph_traversal_bfs,
    parallel_vector_score, score_hybrid_node,
};

/// 图节点类型
#[derive(Debug, Clone)]
pub struct GraphVectorNode {
    pub id: VectorId,
    pub label: String,
    pub embedding: Vec<f32>,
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
    pub query_vector: Vec<f32>,
    pub label_filter: Option<String>,
    pub start_node: Option<VectorId>,
    pub max_depth: usize,
    pub k: usize,
    /// 图距离权重（0.0 = 纯向量搜索, 1.0 = 纯图搜索）
    pub graph_weight: f32,
    pub metric: DistanceMetric,
}

/// 混合搜索结果
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: VectorId,
    pub vector_score: f32,
    pub graph_score: f32,
    pub combined_score: f32,
    pub path: Vec<VectorId>,
}

/// 图+向量融合索引
pub struct GraphVectorIndex {
    nodes: HashMap<VectorId, GraphVectorNode>,
    adjacency: HashMap<VectorId, Vec<(VectorId, String, f32)>>,
    metric: DistanceMetric,
    dim: usize,
    // A32: 随机投影 LSH 索引
    projection_planes: Vec<Vec<f32>>,
    hash_buckets: HashMap<u64, Vec<VectorId>>,
    num_hashes: usize,
    lsh_initialized: bool,
}

impl GraphVectorIndex {
    pub fn new(dim: usize, metric: DistanceMetric) -> Self {
        Self {
            nodes: HashMap::new(),
            adjacency: HashMap::new(),
            metric,
            dim,
            projection_planes: Vec::new(),
            hash_buckets: HashMap::new(),
            num_hashes: 8,
            lsh_initialized: false,
        }
    }

    /// A32: 初始化 LSH 随机投影矩阵（使用确定性哈希生成可复现的投影平面）
    fn init_lsh(&mut self) {
        if self.lsh_initialized {
            return;
        }
        // 使用 FNV hash（确定性，无需 rand crate）生成投影平面
        self.projection_planes = (0..self.num_hashes)
            .map(|h| {
                (0..self.dim)
                    .map(|d| {
                        // FNV-1a 混合 h 和 d 生成伪随机值 ∈ [-1.0, 1.0)
                        let mut hash: u64 = 14_639_599_544_686_634_037;
                        hash ^= h as u64;
                        hash = hash.wrapping_mul(1_099_511_628_211);
                        hash ^= d as u64;
                        hash = hash.wrapping_mul(1_099_511_628_211);
                        // 映射到 [-1.0, 1.0)
                        (hash as f32 / u64::MAX as f32) * 2.0 - 1.0
                    })
                    .collect()
            })
            .collect();
        self.lsh_initialized = true;
    }

    /// A32: 计算向量的 LSH 哈希签名
    fn lsh_hash(&self, vec: &[f32]) -> u64 {
        let mut hash: u64 = 0;
        for (i, plane) in self.projection_planes.iter().enumerate() {
            let dot: f32 = plane.iter().zip(vec.iter()).map(|(p, v)| p * v).sum();
            if dot >= 0.0 {
                hash |= 1u64 << (i % 64);
            }
        }
        hash
    }

    /// A32: 重建 LSH 桶索引（节点有增删时调用）
    fn rebuild_lsh(&mut self) {
        self.hash_buckets.clear();
        for (&node_id, node) in &self.nodes {
            let hash = self.lsh_hash(&node.embedding);
            self.hash_buckets.entry(hash).or_default().push(node_id);
        }
    }

    /// 添加图节点（带向量）
    pub fn add_node(&mut self, node: GraphVectorNode) {
        if node.embedding.len() == self.dim {
            self.nodes.insert(node.id, node);
            // A32: 节点增加后需要重建 LSH
            self.lsh_initialized = false;
        }
    }

    /// 添加边
    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.adjacency.entry(edge.source).or_default().push((
            edge.target,
            edge.label.clone(),
            edge.weight,
        ));
        // 无向图：双向
        self.adjacency
            .entry(edge.target)
            .or_default()
            .push((edge.source, edge.label, edge.weight));
    }

    /// TigerVector 混合搜索: 图遍历 + 向量相似度融合
    pub fn hybrid_search(&self, query: &HybridQuery) -> Vec<HybridResult> {
        // 步骤 1: 图遍历（如果指定了起始节点）
        let candidates = query
            .start_node
            .map(|start| {
                graph_traversal_bfs(
                    &self.nodes,
                    &self.adjacency,
                    start,
                    query.max_depth,
                    &query.label_filter,
                )
            })
            .unwrap_or_default();

        // 步骤 2: 确定搜索范围 + 计算融合分数
        let search_nodes: Vec<VectorId> = if candidates.is_empty() {
            if query.start_node.is_none() {
                // 纯向量模式（未指定 start_node）：扫描全部节点
                self.nodes.keys().copied().collect()
            } else {
                // 指定了 start_node 但无可达候选：返回空，避免泄漏不可达数据
                Vec::new()
            }
        } else {
            candidates.keys().copied().collect()
        };

        let mut results: Vec<HybridResult> = search_nodes
            .iter()
            .filter_map(|&node_id| {
                let node = self.nodes.get(&node_id)?;
                if let Some(ref label) = query.label_filter
                    && node.label != *label
                {
                    return None;
                }
                Some(score_hybrid_node(
                    node,
                    &query.query_vector,
                    &candidates,
                    query.graph_weight,
                    query.max_depth,
                    self.metric,
                ))
            })
            .collect();

        results.sort_by(|a, b| {
            b.combined_score
                .partial_cmp(&a.combined_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(query.k);
        results
    }

    /// 纯向量搜索: 小规模直接扫描，大规模 LSH ANN 索引加速
    pub fn vector_search(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let n = self.nodes.len();
        if n <= 1000 {
            // 小规模直接扫描
            let mut scored: Vec<(VectorId, f32)> = self
                .nodes
                .iter()
                .map(|(&id, node)| (id, finite_distance(query, &node.embedding, self.metric)))
                .collect();
            scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(k);
            return scored;
        }

        // A32: 大规模时初始化/重建 LSH ANN 索引
        if !self.lsh_initialized {
            self.init_lsh();
            self.rebuild_lsh();
        }

        // Hamming 距离 ≤ 3 的桶收集候选集
        let query_hash = self.lsh_hash(query);
        let candidate_ids = collect_lsh_candidates(&self.hash_buckets, query_hash, self.num_hashes);

        // 候选集太小: 回退到并行暴力全量搜索
        if candidate_ids.len() < k * 10 {
            return parallel_vector_score(&self.nodes, query, k, self.metric);
        }

        // 在候选集上精确计算距离
        let mut scored: Vec<(VectorId, f32)> = candidate_ids
            .iter()
            .filter_map(|&id| {
                self.nodes
                    .get(&id)
                    .map(|node| (id, finite_distance(query, &node.embedding, self.metric)))
            })
            .collect();

        scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);

        tracing::debug!(
            total_nodes = n,
            candidate_nodes = candidate_ids.len(),
            lsh_speedup = n as f32 / candidate_ids.len().max(1) as f32,
            "A32: LSH ANN candidate set reduced"
        );

        scored
    }

    /// 图+向量 JOIN: 使用 L2 范数排序 + 二分查找剪枝（M48 优化）
    pub fn semantic_join(
        &self,
        label_a: &str,
        label_b: &str,
        threshold: f32,
    ) -> Vec<(VectorId, VectorId, f32)> {
        let nodes_a: Vec<&GraphVectorNode> =
            self.nodes.values().filter(|n| n.label == label_a).collect();
        let nodes_b: Vec<&GraphVectorNode> =
            self.nodes.values().filter(|n| n.label == label_b).collect();

        if nodes_a.is_empty() || nodes_b.is_empty() {
            return vec![];
        }
        binary_search_join(&nodes_a, &nodes_b, threshold, self.metric)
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
