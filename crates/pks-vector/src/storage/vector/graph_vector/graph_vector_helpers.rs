//! GraphVectorIndex 的搜索和计算辅助函数
use std::collections::{HashMap, HashSet, VecDeque};

use super::super::distance::{DistanceMetric, distance};
use super::super::hnsw::VectorId;

use crate::vector::graph_vector::{GraphVectorNode, HybridResult};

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

// ────────────────── 覆盖测试（纯函数全量）──────────────────

#[cfg(test)]
mod graph_vector_helpers_tests {
    use super::*;
    use crate::storage::vector::graph_vector::HybridResult;

    fn node(id: u64, label: &str, embedding: Vec<f32>) -> GraphVectorNode {
        GraphVectorNode {
            id,
            label: label.into(),
            embedding,
            properties: HashMap::new(),
        }
    }

    fn small_graph() -> (HashMap<u64, GraphVectorNode>, HashMap<u64, Vec<(u64, String, f32)>>) {
        let mut nodes = HashMap::new();
        nodes.insert(1, node(1, "person", vec![1.0, 0.0]));
        nodes.insert(2, node(2, "person", vec![0.9, 0.1]));
        nodes.insert(3, node(3, "item", vec![0.0, 1.0]));
        nodes.insert(4, node(4, "item", vec![0.2, 0.8]));
        let mut adj = HashMap::new();
        adj.insert(1, vec![(2, "knows".into(), 1.0), (3, "likes".into(), 0.5)]);
        adj.insert(3, vec![(4, "similar".into(), 0.9)]);
        (nodes, adj)
    }

    /// BFS：从 1 出发遍历全图，深度=图跳数，路径连续
    #[test]
    fn bfs_traverses_with_depth_and_path() {
        let (nodes, adj) = small_graph();
        let r = graph_traversal_bfs(&nodes, &adj, 1, 5, &None);
        assert_eq!(r.len(), 4, "全图可达");
        assert_eq!(r.get(&1).unwrap().0, 0.0, "起点深度 0");
        assert_eq!(r.get(&2).unwrap().0, 1.0, "直连深度 1");
        assert_eq!(r.get(&4).unwrap().0, 2.0, "经 3 跳 2");
        assert_eq!(r.get(&4).unwrap().1, &[1u64, 3, 4], "路径连续");
    }

    /// BFS：max_depth 剪枝（depth=1 时 4 不可达）
    #[test]
    fn bfs_respects_max_depth() {
        let (nodes, adj) = small_graph();
        let r = graph_traversal_bfs(&nodes, &adj, 1, 1, &None);
        assert!(r.contains_key(&3));
        assert!(!r.contains_key(&4), "深度 2 的节点被剪枝");
    }

    /// BFS：label 过滤只收匹配节点（仍沿全图遍历）
    #[test]
    fn bfs_label_filter() {
        let (nodes, adj) = small_graph();
        let r = graph_traversal_bfs(&nodes, &adj, 1, 5, &Some("item".into()));
        assert!(!r.contains_key(&1), "person 起点被过滤");
        assert!(r.contains_key(&3) && r.contains_key(&4), "item 节点保留");
    }

    /// BFS：起点不在图中 → 空
    #[test]
    fn bfs_unknown_start_empty() {
        let (nodes, adj) = small_graph();
        assert!(graph_traversal_bfs(&nodes, &adj, 99, 5, &None).is_empty());
    }

    /// finite_distance：NaN 距离钳为 f32::MAX（防污染排序）
    #[test]
    fn finite_distance_clamps_nan() {
        let d = finite_distance(&[f32::NAN], &[1.0], DistanceMetric::L2);
        assert_eq!(d, f32::MAX, "NaN 距离钳位");
        assert_eq!(finite_distance(&[1.0, 2.0], &[1.0, 2.0], DistanceMetric::L2), 0.0);
    }

    /// score_hybrid_node：graph_weight=0 纯向量、=1 纯图、未在候选集 → 图分按 MAX 兜底
    #[test]
    fn score_hybrid_weight_blending() {
        let (nodes, _adj) = small_graph();
        let n = nodes.get(&1).unwrap().clone();
        let mut candidates = HashMap::new();
        candidates.insert(1u64, (2.0f32, vec![1, 3, 4]));

        // 纯向量
        let r0 = score_hybrid_node(&n, &[1.0, 0.0], &candidates, 0.0, 5, DistanceMetric::L2);
        assert!((r0.vector_score - 1.0).abs() < 1e-6, "距离 0 → 向量分 1");
        assert!((r0.combined_score - r0.vector_score).abs() < 1e-6, "weight=0 纯向量");

        // 纯图
        let r1 = score_hybrid_node(&n, &[1.0, 0.0], &candidates, 1.0, 5, DistanceMetric::L2);
        assert!((r1.combined_score - r1.graph_score).abs() < 1e-6, "weight=1 纯图");
        assert!((r1.graph_score - (1.0 / (1.0 + 2.0 / 5.0))).abs() < 1e-6);

        // 未在候选集 → 图距 MAX 兜底不 panic
        let empty = HashMap::new();
        let r2 = score_hybrid_node(&n, &[1.0, 0.0], &empty, 0.5, 5, DistanceMetric::L2);
        assert_eq!(r2.id, 1);
        assert!(r2.combined_score.is_finite(), "兜底后有限");
        assert_eq!(r2.path, vec![1], "兜底路径=自身");
    }

    /// LSH：0/1/2/3 位翻转桶全收，4 位翻转不收
    #[test]
    fn lsh_candidates_hamming_radius_3() {
        let mut buckets = HashMap::new();
        buckets.insert(0b0000u64, vec![0u64]);
        buckets.insert(0b0001u64, vec![1]);
        buckets.insert(0b0010u64, vec![2]);
        buckets.insert(0b0011u64, vec![3]);   // 距 2
        buckets.insert(0b0111u64, vec![4]);   // 距 3
        buckets.insert(0b1111u64, vec![5]);   // 距 4（不收）

        let got = collect_lsh_candidates(&buckets, 0b0000, 4);
        for id in [0, 1, 2, 3, 4] {
            assert!(got.contains(&id), "id{id} 应在候选（汉明 ≤3）");
        }
        assert!(!got.contains(&5), "汉明 4 不收");
    }

    /// parallel_vector_score：top-k 距离升序（🟠-11 补排序回归锁）
    #[test]
    fn parallel_score_topk_sorted() {
        let mut nodes = HashMap::new();
        for i in 0..10u64 {
            nodes.insert(i, node(i, "x", vec![i as f32]));
        }
        let out = parallel_vector_score(&nodes, &[0.0], 3, DistanceMetric::L2);
        assert_eq!(out.len(), 3);
        // 最近的应是 id 0,1,2（升序）
        assert_eq!(out[0].0, 0);
        assert!(out[0].1 <= out[1].1 && out[1].1 <= out[2].1, "结果有序");
    }

    /// L2 范数：3-4-5 三角形
    #[test]
    fn l2_norm_basic() {
        assert!((compute_l2_norm(&[3.0, 4.0]) - 5.0).abs() < 1e-6);
        assert_eq!(compute_l2_norm(&[]), 0.0);
    }

    /// binary_search_join：三角不等式剪枝不漏精确对（阈值内全收）
    #[test]
    fn binary_search_join_triangle_prune_sound() {
        let a_nodes: Vec<GraphVectorNode> = (0..5u64)
            .map(|i| node(i, "a", vec![i as f32]))
            .collect();
        let b_nodes: Vec<GraphVectorNode> = (10..15u64)
            .map(|i| node(i, "b", vec![(i - 10) as f32]))
            .collect();
        let a_refs: Vec<&GraphVectorNode> = a_nodes.iter().collect();
        let b_refs: Vec<&GraphVectorNode> = b_nodes.iter().collect();

        let out = binary_search_join(&a_refs, &b_refs, 1.5, DistanceMetric::L2);
        // 精确对拍：阈值内所有对
        let brute: Vec<(u64, u64)> = a_nodes.iter().flat_map(|a| {
            b_nodes.iter().filter_map(move |b| {
                let d = finite_distance(&a.embedding, &b.embedding, DistanceMetric::L2);
                (d <= 1.5).then_some((a.id, b.id))
            })
        })
        .collect();
        let got: std::collections::HashSet<(u64, u64)> = out.iter().map(|(a, b, _)| (*a, *b)).collect();
        let want: std::collections::HashSet<(u64, u64)> = brute.into_iter().collect();
        assert_eq!(got, want, "剪枝零假阴性：{:?} vs {:?}", got, want);
        assert!(out.iter().all(|(_, _, d)| d.is_finite()));
    }

    /// HybridResult 构造面锚点（结构字段契约）
    #[test]
    fn hybrid_result_shape() {
        let h = HybridResult {
            id: 7,
            vector_score: 0.8,
            graph_score: 0.4,
            combined_score: 0.6,
            path: vec![7, 8],
        };
        assert_eq!(h.id, 7);
        assert_eq!(h.path.len(), 2);
    }
}
