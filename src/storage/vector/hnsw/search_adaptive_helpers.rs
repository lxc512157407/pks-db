//! DABS 搜索辅助方法（从 search_adaptive.rs 拆分）
//!
//! 提取重复的结果收集逻辑为公共方法，消除代码重复（铁律 22）。

use std::collections::BinaryHeap;

use super::super::distance::DistNode;
use super::types::{HnswIndex, VectorId};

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
}
