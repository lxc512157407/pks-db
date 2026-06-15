//! Norm-Adaptive MIPS 搜索（SIGMOD 2026）
//!
//! 最大内积搜索（Maximum Inner Product Search）的图索引优化。
//! 标准HNSW基于L2/Cosine距离设计，直接用于内积搜索效果差，
//! 因为内积不满足三角不等式。
//!
//! Norm-Adaptive MIPS 解决方案：
//! - 基于向量范数分层
//! - 搜索时优先访问高范数向量的邻居
//! - 利用 |a·b| ≤ ||a|| * ||b|| 的上界进行剪枝

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// Norm-Adaptive MIPS 搜索
    ///
    /// 上层贪心下降使用内积度量，底层 beam search 使用 MIPS 上界剪枝。
    /// 返回结果以负内积作为"距离"（保持与其他 search 方法一致的距离语义）。
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let query_norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if query_norm < 1e-10 {
            return vec![];
        }

        // 上层贪心下降（用内积作为度量）
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            loop {
                let _improved = false;
                let curr_vec = match self.get_vector(curr_ep) {
                    Some(v) => v,
                    None => break,
                };
                let curr_ip: f32 = query.iter().zip(curr_vec.iter()).map(|(a, b)| a * b).sum();

                let neighbors = match self.nodes.get(curr_ep as usize) {
                    Some(Some(n)) if n.neighbors.len() > l => n.neighbors[l].as_slice(),
                    _ => break,
                };

                let mut best_ip = curr_ip;
                let mut best_nb = curr_ep;
                for &nb in neighbors {
                    if let Some(nb_vec) = self.get_vector(nb) {
                        // MIPS 上界剪枝：|q·v| ≤ ||q|| * ||v||
                        let nb_norm: f32 = nb_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
                        let upper_bound = query_norm * nb_norm;
                        if upper_bound < best_ip {
                            continue;
                        }

                        let ip: f32 = query.iter().zip(nb_vec.iter()).map(|(a, b)| a * b).sum();
                        if ip > best_ip {
                            best_ip = ip;
                            best_nb = nb;
                        }
                    }
                }

                if best_nb == curr_ep {
                    break;
                }
                curr_ep = best_nb;
            }
        }

        // 第 0 层：beam search with MIPS
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        #[derive(Clone, Copy)]
        struct IpNode {
            ip: f32,
            node_id: NodeId,
        }
        impl Eq for IpNode {}
        impl PartialEq for IpNode {
            fn eq(&self, other: &Self) -> bool {
                self.ip == other.ip
            }
        }
        impl PartialOrd for IpNode {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for IpNode {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.ip
                    .partial_cmp(&other.ip)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }
        }

        #[derive(Clone, Copy)]
        struct IpNodeMin {
            ip: f32,
            node_id: NodeId,
        }
        impl Eq for IpNodeMin {}
        impl PartialEq for IpNodeMin {
            fn eq(&self, other: &Self) -> bool {
                self.ip == other.ip
            }
        }
        impl PartialOrd for IpNodeMin {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for IpNodeMin {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                other
                    .ip
                    .partial_cmp(&self.ip)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }
        }

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_ip: f32 = match self.get_vector(curr_ep) {
            Some(v) => query.iter().zip(v.iter()).map(|(a, b)| a * b).sum(),
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<IpNodeMin>::new();
        let mut result = BinaryHeap::<IpNode>::new();

        visited.set(curr_ep);
        candidates.push(IpNodeMin {
            ip: entry_ip,
            node_id: curr_ep,
        });
        result.push(IpNode {
            ip: entry_ip,
            node_id: curr_ep,
        });

        let ef = self.config.ef_search.max(k);

        while let Some(cand) = candidates.pop() {
            if result.len() >= k {
                let min_result_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if cand.ip < min_result_ip {
                    break;
                }
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) {
                    continue;
                }
                let nb_vec = match self.get_vector(nb) {
                    Some(v) => v,
                    None => continue,
                };

                let nb_norm: f32 = nb_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
                let upper_bound = query_norm * nb_norm;
                let min_result_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if result.len() >= k && upper_bound <= min_result_ip {
                    continue;
                }

                let ip: f32 = query.iter().zip(nb_vec.iter()).map(|(a, b)| a * b).sum();
                candidates.push(IpNodeMin { ip, node_id: nb });

                let worst_result = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if result.len() < ef || ip > worst_result {
                    result.push(IpNode { ip, node_id: nb });
                    while result.len() > ef {
                        let min_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                        if let Some(pos) = result.iter().position(|n| n.ip == min_ip) {
                            result = result
                                .into_iter()
                                .enumerate()
                                .filter(|(i, _)| *i != pos)
                                .map(|(_, n)| n)
                                .collect();
                        }
                    }
                }
            }
        }

        let mut result_vec: Vec<(VectorId, f32)> = result
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.ip))
            })
            .collect();
        result_vec.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec.iter_mut().for_each(|(_, d)| *d = -*d);
        result_vec
    }
}
