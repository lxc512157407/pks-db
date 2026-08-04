//! DABS 搜索辅助方法（从 search_adaptive.rs 拆分）
//!
//! 提取重复的结果收集逻辑为公共方法，消除代码重复（铁律 22）。

use std::collections::BinaryHeap;

use super::super::distance::{DistNode, DistNodeMin, DistanceMetric};
use super::types::{HnswIndex, NodeId, VectorId};
use crate::storage::vector::hnsw_ops::BitSet;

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
