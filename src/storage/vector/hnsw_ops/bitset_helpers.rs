//! HNSW 邻居选择启发式算法（从 bitset.rs 拆分）
//!
//! select_neighbors_heuristic 是 HNSW Algorithm 4 的实现，
//! 独立存放以控制 bitset.rs 的文件体积。

use super::super::distance::{distance, DistNode};
use super::super::hnsw::{HnswIndex, NodeId};
use super::bitset::BitSet;

impl HnswIndex {
    /// Heuristic neighbor selection (HNSW Algorithm 4)
    pub(crate) fn select_neighbors_heuristic(
        &self,
        candidates: &[DistNode],
        max_conn: usize,
    ) -> Vec<NodeId> {
        if candidates.is_empty() {
            return vec![];
        }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| {
            a.dist
                .partial_cmp(&b.dist)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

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

            let mut good = true;
            for sel in &selected {
                let sel_vec = match candidate_vecs.iter().find(|(id, _)| *id == sel.node_id) {
                    Some((_, v)) => v,
                    None => continue,
                };
                let d = distance(cand_vec, sel_vec, self.config.metric);
                if d < cand.dist {
                    good = false;
                    break;
                }
            }

            if good {
                selected.push(cand);
            }
        }

        if selected.len() < max_conn {
            let mut selected_bits = BitSet::with_capacity(sorted.len().max(64));
            for s in &selected {
                selected_bits.set(s.node_id);
            }
            for cand in &sorted {
                if selected.len() >= max_conn {
                    break;
                }
                if !selected_bits.set(cand.node_id) {
                    selected.push(*cand);
                }
            }
        }

        selected.iter().map(|d| d.node_id).collect()
    }
}
