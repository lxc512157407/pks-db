//! GraphVectorIndex 的搜索和计算辅助函数
use std::collections::{HashMap, HashSet, VecDeque};

use super::super::distance::{DistanceMetric, distance};
use super::super::hnsw::VectorId;

use crate::storage::vector::graph_vector::{GraphVectorNode, HybridResult};

/// 图遍历 BFS: 从 start 节点出发遍历图，返回 (节点→图距离, 路径)
pub(super) fn graph_traversal_bfs(
    nodes: &HashMap<VectorId, GraphVectorNode>,
    adjacency: &HashMap<VectorId, Vec<(VectorId, String, f32)>>,
    start: VectorId,
    max_depth: usize,
    label_filter: &Option<String>,
) -> HashMap<VectorId, (f32, Vec<VectorId>)> {
    let mut candidates: HashMap<VectorId, (f32, Vec<VectorId>)> = HashMap::new();
    if !nodes.contains_key(&start) {
        return candidates;
    }
    let mut visited = HashMap::new();
    let mut queue = VecDeque::from([(start, 0usize, vec![start])]);

    while let Some((node_id, depth, path)) = queue.pop_front() {
        if depth > max_depth || visited.contains_key(&node_id) || !nodes.contains_key(&node_id) {
            continue;
        }
        visited.insert(node_id, depth);

        let label_matches = label_filter
            .as_ref()
            .is_none_or(|label| nodes.get(&node_id).is_some_and(|node| node.label == *label));
        if label_matches {
            candidates.insert(node_id, (depth as f32, path.clone()));
        }

        if let Some(neighbors) = adjacency.get(&node_id) {
            for &(target, _, _) in neighbors {
                if nodes.contains_key(&target) && !visited.contains_key(&target) {
                    let mut new_path = path.clone();
                    new_path.push(target);
                    queue.push_back((target, depth + 1, new_path));
                }
            }
        }
    }
    candidates
}

/// 为单个节点计算混合分数（向量 + 图距离融合）
pub(super) fn finite_distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    let d = distance(a, b, metric);
    if d.is_finite() { d } else { f32::MAX }
}

pub(super) fn score_hybrid_node(
    node: &GraphVectorNode,
    query_vector: &[f32],
    candidates: &HashMap<VectorId, (f32, Vec<VectorId>)>,
    graph_weight: f32,
    max_depth: usize,
    metric: DistanceMetric,
) -> HybridResult {
    let vec_dist = finite_distance(query_vector, &node.embedding, metric);
    let (graph_dist, path) = candidates
        .get(&node.id)
        .cloned()
        .unwrap_or((f32::MAX, vec![node.id]));

    let max_graph_dist = max_depth as f32;
    let vector_score = 1.0 / (1.0 + vec_dist);
    let graph_score = 1.0 / (1.0 + graph_dist / max_graph_dist.max(1.0));
    let combined = (1.0 - graph_weight) * vector_score + graph_weight * graph_score;

    HybridResult {
        id: node.id,
        vector_score,
        graph_score,
        combined_score: combined,
        path,
    }
}

/// LSH 桶收集: 从 query_hash 出发，收集 Hamming 距离 ≤ 3 的桶中的候选节点
pub(super) fn collect_lsh_candidates(
    hash_buckets: &HashMap<u64, Vec<VectorId>>,
    query_hash: u64,
    num_hashes: usize,
) -> HashSet<VectorId> {
    let mut candidate_ids: HashSet<VectorId> = HashSet::new();

    let add_bucket = |hash: u64, ids: &mut HashSet<VectorId>| {
        if let Some(bucket) = hash_buckets.get(&hash) {
            for &id in bucket {
                ids.insert(id);
            }
        }
    };

    add_bucket(query_hash, &mut candidate_ids);
    let bits = num_hashes.min(64);
    for i in 0..bits {
        add_bucket(query_hash ^ (1u64 << i), &mut candidate_ids);
        for j in (i + 1)..bits {
            add_bucket(query_hash ^ (1u64 << i) ^ (1u64 << j), &mut candidate_ids);
            for kbit in (j + 1)..bits {
                add_bucket(
                    query_hash ^ (1u64 << i) ^ (1u64 << j) ^ (1u64 << kbit),
                    &mut candidate_ids,
                );
            }
        }
    }
    candidate_ids
}

/// 并行暴力向量评分（候选集不足时的回退路径）
pub(super) fn parallel_vector_score(
    nodes: &HashMap<VectorId, GraphVectorNode>,
    query: &[f32],
    k: usize,
    metric: DistanceMetric,
) -> Vec<(VectorId, f32)> {
    use rayon::prelude::*;

    let mut scored: Vec<(VectorId, f32)> = nodes
        .par_iter()
        .map(|(&id, node)| (id, finite_distance(query, &node.embedding, metric)))
        .collect();
    let pivot = k.min(scored.len().saturating_sub(1));
    scored.select_nth_unstable_by(pivot, |a, b| {
        a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
    });
    scored.truncate(k);
    // 🟠-11 审计：select_nth_unstable_by 仅保证 pivot 处元素正确，
    // 不保证前 k 个元素有序。调用方（如混合搜索）可能依赖结果有序，
    // 补一次全排序使 top-k 结果确定。
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    scored
}

/// L2 范数快速计算
pub(super) fn compute_l2_norm(embedding: &[f32]) -> f32 {
    embedding.iter().map(|x| x * x).sum::<f32>().sqrt()
}

/// 基于 L2 范数二分查找的 semantic join 核心逻辑（M48 优化）
///
/// 利用三角不等式 |‖a‖ - ‖b‖| ≤ dist(a,b) 进行剪枝：
/// 当 |norm_a - norm_b| > threshold 时，dist(a,b) > threshold，安全跳过。
#[allow(clippy::cognitive_complexity)] // 二分搜索JOIN包含多层循环和条件分支（三角不等式剪枝/双指针迭代），拆分会破坏算法完整性
pub(super) fn binary_search_join(
    nodes_a: &[&GraphVectorNode],
    nodes_b: &[&GraphVectorNode],
    threshold: f32,
    metric: DistanceMetric,
) -> Vec<(VectorId, VectorId, f32)> {
    if !threshold.is_finite() {
        return Vec::new();
    }
    if threshold < 0.0 && metric != DistanceMetric::InnerProduct {
        return Vec::new();
    }
    let mut matches = Vec::new();
    if metric != DistanceMetric::L2 {
        for na in nodes_a {
            for nb in nodes_b {
                let dist = finite_distance(&na.embedding, &nb.embedding, metric);
                if dist <= threshold {
                    matches.push((na.id, nb.id, dist));
                }
            }
        }
        matches.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        return matches;
    }

    let mut b_with_norms: Vec<(&GraphVectorNode, f32)> = nodes_b
        .iter()
        .map(|nb| (*nb, compute_l2_norm(&nb.embedding)))
        .collect();
    b_with_norms.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let b_norms: Vec<f32> = b_with_norms.iter().map(|(_, n)| *n).collect();

    for na in nodes_a {
        let norm_a = compute_l2_norm(&na.embedding);
        if !norm_a.is_finite() {
            continue;
        }
        let lo = norm_a - threshold;
        let hi = norm_a + threshold;

        let start = b_norms.partition_point(|&n| n < lo);
        for (idx, (nb, _)) in b_with_norms[start..].iter().enumerate() {
            if b_norms[start + idx] > hi {
                break;
            }
            let dist = finite_distance(&na.embedding, &nb.embedding, metric);
            if dist <= threshold {
                matches.push((na.id, nb.id, dist));
            }
        }
    }
    matches.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    matches
}
