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
        // L33 修复：移除死变量 _improved，best_ip 初始化为 curr_ip 后在邻居遍历中真正更新
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            loop {
                let curr_vec = match self.get_vector(curr_ep) {
                    Some(v) => v,
                    None => break,
                };
                let curr_ip: f32 = query.iter().zip(curr_vec.iter()).map(|(a, b)| a * b).sum();

                let neighbors = match self.get_neighbors_layer(curr_ep, l) {
                    Some(neighbors) if !neighbors.is_empty() => neighbors,
                    _ => break,
                };

                let mut best_ip = curr_ip;
                let mut best_nb = curr_ep;
                for &nb in &neighbors {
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
        // B96: 使用 IpNodeMin（最小堆）作为结果集，peek/pop 操作 O(log n)
        let mut result = BinaryHeap::<IpNodeMin>::new();

        visited.set(curr_ep);
        candidates.push(IpNodeMin {
            ip: entry_ip,
            node_id: curr_ep,
        });
        result.push(IpNodeMin {
            ip: entry_ip,
            node_id: curr_ep,
        });

        let ef = self.config.ef_search.max(k);

        while let Some(cand) = candidates.pop() {
            if result.len() >= k {
                // peek 返回最小 ip（最差结果），O(1)
                let min_result_ip = result.peek().map_or(f32::MAX, |n| n.ip);
                if cand.ip < min_result_ip {
                    break;
                }
            }

            let neighbors = match self.get_neighbors_layer(cand.node_id, 0) {
                Some(neighbors) if !neighbors.is_empty() => neighbors,
                _ => continue,
            };

            for &nb in &neighbors {
                if visited.set(nb) {
                    continue;
                }
                let nb_vec = match self.get_vector(nb) {
                    Some(v) => v,
                    None => continue,
                };

                let nb_norm: f32 = nb_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
                let upper_bound = query_norm * nb_norm;
                let min_result_ip = result.peek().map_or(f32::MAX, |n| n.ip);
                if result.len() >= k && upper_bound <= min_result_ip {
                    continue;
                }

                let ip: f32 = query.iter().zip(nb_vec.iter()).map(|(a, b)| a * b).sum();
                candidates.push(IpNodeMin { ip, node_id: nb });

                // B96: O(log n) 驱逐而非 O(n) 扫描
                if result.len() < ef || ip > min_result_ip {
                    result.push(IpNodeMin { ip, node_id: nb });
                    while result.len() > ef {
                        result.pop(); // 移除最小 ip，O(log n)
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
