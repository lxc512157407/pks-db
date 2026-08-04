//! HNSW 邻居选择启发式算法（从 bitset.rs 拆分）
//!
//! select_neighbors_heuristic 是 HNSW Algorithm 4 的实现，
//! 独立存放以控制 bitset.rs 的文件体积。

use super::super::distance::{DistNode, distance};
use super::super::hnsw::{HnswIndex, NodeId};
use super::bitset::BitSet;

impl HnswIndex {
    /// Heuristic neighbor selection (HNSW Algorithm 4)
    ///
    /// 编排逻辑（满足铁律 3）：候选排序委托给 `prepare_sorted_candidates`，
    /// 候选"良好性"判定委托给 `is_candidate_good`，不足时补足委托给 `backfill_selected`。
    pub(crate) fn select_neighbors_heuristic(
        &self,
        candidates: &[DistNode],
        max_conn: usize,
    ) -> Vec<NodeId> {
        if candidates.is_empty() {
            return vec![];
        }

        let sorted = Self::prepare_sorted_candidates(candidates);
        let max_conn = max_conn.min(sorted.len());
        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        let candidate_vecs: Vec<(NodeId, &[f32])> = sorted
            .iter()
            .filter_map(|c| self.get_vector(c.node_id).map(|v| (c.node_id, v)))
            .collect();

        for &cand in sorted.iter() {
            if selected.len() >= max_conn {
                break;
            }

            let cand_vec = match candidate_vecs.iter().find(|(id, _)| *id == cand.node_id) {
                Some((_, v)) => v,
                None => continue,
            };

            if self.is_candidate_good(cand_vec, &selected, &candidate_vecs, cand.dist) {
                selected.push(cand);
            }
        }

        Self::backfill_selected(&mut selected, &sorted, max_conn);

        selected.iter().map(|d| d.node_id).collect()
    }

    /// 排序并去重候选列表（按距离升序，同节点去重）
    fn prepare_sorted_candidates(candidates: &[DistNode]) -> Vec<DistNode> {
        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| {
            a.dist
                .partial_cmp(&b.dist)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        sorted.dedup_by(|a, b| a.node_id == b.node_id);
        sorted
    }

    /// 判断候选向量是否"良好"：与所有已选向量的距离均不小于候选自身的距离
    /// （HNSW Algorithm 4 的多样性约束：若存在更近的已选向量则该候选被剔除）
    fn is_candidate_good(
        &self,
        cand_vec: &[f32],
        selected: &[DistNode],
        candidate_vecs: &[(NodeId, &[f32])],
        cand_dist: f32,
    ) -> bool {
        for sel in selected {
            let sel_vec = match candidate_vecs.iter().find(|(id, _)| *id == sel.node_id) {
                Some((_, v)) => v,
                None => continue,
            };
            let d = distance(cand_vec, sel_vec, self.config.metric);
            if d < cand_dist {
                return false;
            }
        }
        true
    }

    /// 启发式选择不足 max_conn 时，按距离顺序补足剩余候选
    fn backfill_selected(selected: &mut Vec<DistNode>, sorted: &[DistNode], max_conn: usize) {
        if selected.len() >= max_conn {
            return;
        }
        let mut selected_bits = BitSet::with_capacity(sorted.len().max(64));
        for s in selected.iter() {
            selected_bits.set(s.node_id);
        }
        for cand in sorted {
            if selected.len() >= max_conn {
                break;
            }
            if !selected_bits.set(cand.node_id) {
                selected.push(*cand);
            }
        }
    }
}
