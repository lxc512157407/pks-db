//! DABS 搜索辅助方法（从 search_adaptive.rs 拆分）
//!
//! 提取重复的结果收集逻辑为公共方法，消除代码重复（铁律 22）。

use std::collections::BinaryHeap;

use super::super::distance::{DistNode, DistNodeMin, DistanceMetric};
use super::types::{HnswIndex, NodeId, VectorId};
use crate::vector::hnsw_ops::BitSet;

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use super::super::types::{HnswConfig, HnswNode};

    /// should_terminate_by_distance: result_len < adaptive_ef → 不终止
    #[test]
    fn should_not_terminate_before_ef() {
        let result = HnswIndex::should_terminate_by_distance(
            3,   // result_len
            10,  // adaptive_ef
            2.0, // cand_dist
            1.0, // furthest_dist
        );
        assert!(!result, "result_len < adaptive_ef 时不应终止");
    }

    /// should_terminate_by_distance: result_len >= adaptive_ef 且 ratio <= 1.5 → 不终止
    #[test]
    fn should_not_terminate_when_ratio_low() {
        let result = HnswIndex::should_terminate_by_distance(
            10, // result_len >= adaptive_ef
            10, // adaptive_ef
            1.0,  // cand_dist
            1.0,  // furthest_dist (ratio = 1.0)
        );
        assert!(!result, "ratio <= 1.5 时不应终止");
    }

    /// should_terminate_by_distance: result_len >= adaptive_ef 且 ratio > 1.5 → 终止
    #[test]
    fn should_terminate_when_ratio_high() {
        let result = HnswIndex::should_terminate_by_distance(
            10, // result_len >= adaptive_ef
            10, // adaptive_ef
            3.0, // cand_dist
            1.0, // furthest_dist (ratio = 3.0 > 1.5)
        );
        assert!(result, "ratio > 1.5 时应终止");
    }

    /// should_terminate_by_distance: furthest_dist = 0 时 ratio = 1.0 → 不终止
    #[test]
    fn should_not_terminate_when_furthest_zero() {
        let result = HnswIndex::should_terminate_by_distance(
            10,
            10,
            5.0,  // cand_dist
            0.0,  // furthest_dist = 0 → ratio = 1.0
        );
        assert!(!result, "furthest_dist=0 时 ratio=1.0，不终止");
    }

    /// dabs_adjust_ef: improved=true → ef 回升，expansions 归零
    #[test]
    fn dabs_adjust_ef_improved() {
        let (new_ef, new_expansions) = HnswIndex::dabs_adjust_ef(
            true,   // improved
            8,      // current_ef
            10,     // initial_ef
            3,      // min_ef
            5,      // expansions_since_improvement
            3,      // max_stale
            2,      // k
        );
        assert_eq!(new_ef, 10, "improved 且 current < initial → 回升到 initial");
        assert_eq!(new_expansions, 0, "improved 后 expansions 归零");
    }

    /// dabs_adjust_ef: improved=false 且 expansions < max_stale → ef 不变
    #[test]
    fn dabs_adjust_ef_no_improve_no_stale() {
        let (new_ef, new_expansions) = HnswIndex::dabs_adjust_ef(
            false,  // improved
            8,      // current_ef
            10,     // initial_ef
            3,      // min_ef
            2,      // expansions_since_improvement (< max_stale)
            5,      // max_stale
            2,      // k
        );
        assert_eq!(new_ef, 8, "未达 max_stale 时 ef 不变");
        assert_eq!(new_expansions, 3, "expansions 递增");
    }

    /// dabs_adjust_ef: improved=false 且 expansions >= max_stale → ef 下降
    #[test]
    fn dabs_adjust_ef_stale_shrink() {
        let (new_ef, new_expansions) = HnswIndex::dabs_adjust_ef(
            false,  // improved
            8,      // current_ef
            10,     // initial_ef
            3,      // min_ef
            5,      // expansions_since_improvement >= max_stale
            3,      // max_stale
            2,      // k
        );
        // 8 * 3 / 4 = 6, max(6, 3) = 6
        assert_eq!(new_ef, 6, "stale 超限后 ef 降至 current*3/4={}", 8*3/4);
        assert_eq!(new_expansions, 6, "expansions 递增");
    }

    /// dabs_adjust_ef: improved=false 但 ef 已达 min_ef → 保持 min_ef
    #[test]
    fn dabs_adjust_ef_at_min_floor() {
        let (new_ef, _) = HnswIndex::dabs_adjust_ef(
            false,
            4,   // current_ef = min_ef + 1
            10,
            3,   // min_ef
            5,   // stale
            3,
            2,
        );
        // (4 * 3 / 4).max(3) = 3.max(3) = 3
        assert_eq!(new_ef, 3, "ef 已达 min_ef 时保底");
    }

    /// dabs_init_heaps: 验证返回三个堆的初始状态
    #[test]
    fn dabs_init_heaps_returns_correct_state() {
        let entry: NodeId = 0;
        let entry_vec = &[1.0, 2.0, 3.0, 4.0];
        let query = &[1.0, 2.0, 3.0, 4.0]; // 相同向量，距离=0
        let metric = DistanceMetric::L2;

        let (_visited, candidates, result) = HnswIndex::dabs_init_heaps(
            entry, entry_vec, query, metric, 100,
        );

        // candidates 和 result 各有一个 entry
        assert_eq!(candidates.len(), 1);
        assert_eq!(result.len(), 1);
        // entry 距离为 0（L2 相同向量）
        assert_eq!(candidates.peek().unwrap().dist, 0.0);
        assert_eq!(result.peek().unwrap().dist, 0.0);
    }

    /// dabs_init_heaps: 不同 metric 计算不同距离
    #[test]
    fn dabs_init_heaps_metric_impact() {
        let entry: NodeId = 0;
        let entry_vec = &[1.0, 0.0];
        let query = &[0.0, 1.0];
        let node_count = 10;

        let (_, candidates_l2, _) = HnswIndex::dabs_init_heaps(
            entry, entry_vec, query, DistanceMetric::L2, node_count,
        );
        let (_, candidates_cosine, _) = HnswIndex::dabs_init_heaps(
            entry, entry_vec, query, DistanceMetric::Cosine, node_count,
        );

        // L2: sqrt((1-0)^2 + (0-1)^2) = sqrt(2) ≈ 1.414
        // Cosine: 1 - (1*0 + 0*1)/(sqrt(1)*sqrt(1)) = 1
        let l2_dist = candidates_l2.peek().unwrap().dist;
        let cos_dist = candidates_cosine.peek().unwrap().dist;
        assert!((l2_dist - 1.4142135).abs() < 0.001, "L2 距离应为 sqrt(2)，实际 {}", l2_dist);
        assert!((cos_dist - 1.0).abs() < 0.001, "Cosine 距离应为 1.0，实际 {}", cos_dist);
    }

    /// collect_dabs_results: 空堆返回空结果
    #[test]
    fn collect_dabs_results_empty_heap() {
        // 构造空 HnswIndex（nodes 为空）
        let config = HnswConfig {
            m: 16,
            m0: 32,
            ef_construction: 200,
            ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::L2,
            dim: 4,
            pq_m: 0,
            search_patience: 5,
        };
        let index = HnswIndex::new(config);
        let heap: BinaryHeap<DistNode> = BinaryHeap::new();

        let results = index.collect_dabs_results(&heap, 10);
        assert!(results.is_empty(), "空堆应返回空结果");
    }

    /// collect_dabs_results: k=0 返回空结果
    #[test]
    fn collect_dabs_results_k_zero() {
        let config = HnswConfig {
            m: 16,
            m0: 32,
            ef_construction: 200,
            ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::L2,
            dim: 4,
            pq_m: 0,
            search_patience: 5,
        };
        let mut index = HnswIndex::new(config);

        // 手动构造节点并插入 nodes（pub(crate) 字段可从同 crate 访问）
        let node = HnswNode {
            id: 0, // VectorId = u64
            vector: vec![1.0, 2.0, 3.0, 4.0],
            pq_code: None,
            neighbors_flat: vec![],
            neighbor_offsets: vec![0, 0],
            level: 0,
            neighbors_compressed: false,
        };
        index.nodes.push(Some(node));
        index.id_map.insert(0, 0); // VectorId(u64) → NodeId(u32)

        let mut heap = BinaryHeap::new();
        heap.push(DistNode { dist: 0.5, node_id: 0 });

        let results = index.collect_dabs_results(&heap, 0);
        assert!(results.is_empty(), "k=0 应返回空结果");
    }
}

impl HnswIndex {
    /// 从结果堆中提取排序后的 top-k 结果
    ///
    /// search_dabs 和 search_dabs_filtered 共用此逻辑，
    /// 避免重复的 filter_map + sort + truncate 代码块。
    pub(crate) fn collect_dabs_results(
        &self,
        heap: &BinaryHeap<DistNode>,
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        let mut result_vec: Vec<(VectorId, f32)> = heap
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result_vec.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec
    }

    /// 初始化 DABS 搜索的堆和访问标记
    pub(crate) fn dabs_init_heaps(
        entry: NodeId,
        entry_vec: &[f32],
        query: &[f32],
        metric: DistanceMetric,
        node_count: usize,
    ) -> (BitSet, BinaryHeap<DistNodeMin>, BinaryHeap<DistNode>) {
        use super::super::distance::distance;

        let mut visited = BitSet::with_capacity(node_count.max(64));
        let entry_dist = distance(query, entry_vec, metric);

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin {
            dist: entry_dist,
            node_id: entry,
        });
        result.push(DistNode {
            dist: entry_dist,
            node_id: entry,
        });

        (visited, candidates, result)
    }

    /// DABS 终止条件：候选距离显著大于结果最远距离
    pub(crate) fn should_terminate_by_distance(
        result_len: usize,
        adaptive_ef: usize,
        cand_dist: f32,
        furthest_dist: f32,
    ) -> bool {
        if result_len >= adaptive_ef {
            let ratio = if furthest_dist > 0.0 {
                cand_dist / furthest_dist
            } else {
                1.0
            };
            ratio > 1.5
        } else {
            false
        }
    }

    /// DABS 自适应调整 ef 参数
    pub(crate) fn dabs_adjust_ef(
        improved: bool,
        current_ef: usize,
        initial_ef: usize,
        min_ef: usize,
        expansions_since_improvement: u32,
        max_stale: u32,
        k: usize,
    ) -> (usize, u32) {
        if improved {
            let new_ef = if current_ef < initial_ef {
                (current_ef + k).min(initial_ef)
            } else {
                current_ef
            };
            (new_ef, 0)
        } else {
            let new_expansions = expansions_since_improvement + 1;
            let new_ef = if new_expansions >= max_stale && current_ef > min_ef {
                (current_ef * 3 / 4).max(min_ef)
            } else {
                current_ef
            };
            (new_ef, new_expansions)
        }
    }
}
