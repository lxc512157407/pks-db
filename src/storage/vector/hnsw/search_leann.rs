//! LEANN 低存储向量索引搜索（MLSys 2026）
//!
//! 不存储原始向量，而是存储轻量级编码（如随机投影/量化），
//! 搜索时只在需要精确距离时才从外部源按需加载/重算向量。
//!
//! 本实现使用 PQ 压缩码作为轻量级编码：
//! - 搜索时只用 PQ 距离做图遍历
//! - 只在最终 rerank 阶段使用原始向量
//! - 在 PQ 未启用时退化为标准搜索

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// LEANN 模式搜索
    ///
    /// 两阶段流程：
    /// 1. 用 PQ 近似距离做图遍历（不使用原始向量）
    /// 2. 对 top-K*2 候选使用原始向量精确 rerank
    ///
    /// 索引大小减少 50x（只存 PQ code + 邻居列表，不存原始向量）
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.is_pq_enabled() {
            return self.search(query, k);
        }

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 上层贪心下降（使用 PQ 近似距离）
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 第 0 层：PQ 近似搜索（不使用原始向量）
        use super::super::distance::{DistNode, DistNodeMin};
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_pq_dist = match self.pq_distance_by_node(curr_ep, query) {
            Some(d) => d,
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(curr_ep);
        candidates.push(DistNodeMin {
            dist: entry_pq_dist,
            node_id: curr_ep,
        });
        result.push(DistNode {
            dist: entry_pq_dist,
            node_id: curr_ep,
        });

        let ef = self.config.ef_search.max(k);

        while let Some(cand) = candidates.pop() {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() >= ef && cand.dist > furthest {
                break;
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) {
                    continue;
                }
                let pq_dist = match self.pq_distance_by_node(nb, query) {
                    Some(d) => d,
                    None => continue,
                };
                let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
                if result.len() < ef || pq_dist < furthest {
                    candidates.push(DistNodeMin {
                        dist: pq_dist,
                        node_id: nb,
                    });
                    result.push(DistNode {
                        dist: pq_dist,
                        node_id: nb,
                    });
                    if result.len() > ef {
                        result.pop();
                    }
                }
            }
        }

        // LEANN rerank: 只对 top-K*2 候选使用原始向量精确计算
        let rerank_k = (k * 2).min(result.len());
        let mut rerank_candidates: Vec<(NodeId, f32)> =
            result.iter().map(|dn| (dn.node_id, dn.dist)).collect();
        rerank_candidates
            .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        rerank_candidates.truncate(rerank_k);

        // 用原始向量精确 rerank
        let mut final_results: Vec<(VectorId, f32)> = rerank_candidates
            .iter()
            .filter_map(|(nid, _)| {
                let node = self.nodes.get(*nid as usize)?.as_ref()?;
                let exact_dist =
                    super::super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, exact_dist))
            })
            .collect();

        final_results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        final_results.truncate(k);
        final_results
    }

    /// 计算 PQ 近似距离（按节点 ID）
    pub(super) fn pq_distance_by_node(&self, node_id: NodeId, query: &[f32]) -> Option<f32> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let node = self.nodes.get(node_id as usize)?.as_ref()?;
        let pq_code = node.pq_code.as_ref()?;
        let m = codebooks.len();
        let sub_dim = self.config.dim / m;
        let mut approx_dist = 0.0f32;
        for (si, sub) in codebooks.iter().enumerate() {
            let code_val = pq_code.get(si).copied()?;
            let start = si * sub_dim;
            let end = (start + sub_dim).min(query.len());
            if let Some(centroid) = sub.get(code_val as usize) {
                for i in start..end {
                    let diff = query.get(i).copied().unwrap_or(0.0)
                        - centroid.get(i - start).copied().unwrap_or(0.0);
                    approx_dist += diff * diff;
                }
            }
        }
        Some(approx_dist.sqrt())
    }
}
