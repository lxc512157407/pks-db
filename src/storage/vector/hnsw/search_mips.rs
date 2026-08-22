//! Norm-Adaptive MIPS 搜索（SIGMOD 2026）
//!
//! 实现成熟度: [Partial]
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
use crate::storage::vector::hnsw_ops::BitSet;
use std::collections::BinaryHeap;

/// 最小堆节点：用于 beam search 的候选集与结果集。
///
/// `Ord` 反向实现，使 `BinaryHeap`（最大堆）表现为按 `ip` 升序的最小堆，
/// `peek()`/`pop()` 返回当前结果集中 ip 最小（最差）的节点，O(1)/O(log n)。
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
        // 反向比较：ip 大者排序更小 → BinaryHeap 顶点为 ip 最小者。
        other
            .ip
            .partial_cmp(&self.ip)
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

impl HnswIndex {
    /// Norm-Adaptive MIPS 搜索
    ///
    /// 上层贪心下降使用内积度量，底层 beam search 使用 MIPS 上界剪枝。
    /// 返回结果以负内积作为"距离"（保持与其他 search 方法一致的距离语义）。
    ///
    /// 编排逻辑（满足铁律 3）：两阶段算法分别委托给 `greedy_descent`
    /// 与 `layer0_beam_search`，本函数仅做入口校验与结果转换。
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        // 入口校验：无入口点或零范数查询直接返回空。
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };
        let query_norm = norm(query);
        if query_norm < 1e-10 {
            return vec![];
        }

        // 阶段 1：上层贪心下降，确定第 0 层入口。
        let curr_ep = self.mips_greedy_descent(query, query_norm, ep);
        // 阶段 2：第 0 层 beam search，收集 top-ef 候选。
        let heap = self.mips_layer0_beam(query, query_norm, curr_ep, k);
        // 结果转换：堆 → 按 ip 降序 → 取 top-k → 取负作为"距离"。
        heap_to_distance(heap, k, |id| {
            self.nodes.get(id as usize)?.as_ref().map(|n| n.id)
        })
    }

    /// 阶段 1：上层贪心下降（L1..Lmax）。
    ///
    /// 在每层沿内积最大的邻居前进，直到本层无更优邻居即下降一层。
    /// MIPS 上界剪枝：邻居 `||nb|| * ||q|| < 当前最佳 ip` 时跳过。
    fn mips_greedy_descent(&self, query: &[f32], query_norm: f32, ep: NodeId) -> NodeId {
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            while let Some(curr_vec) = self.get_vector(curr_ep) {
                // 本层入口的当前内积，作为本层贪心的初值。
                let curr_ip = inner_product(query, curr_vec);
                let neighbors = match self.get_neighbors_layer(curr_ep, l) {
                    Some(n) if !n.is_empty() => n,
                    _ => break,
                };
                // 在邻居中找内积更大者；命中上界剪枝则跳过该邻居。
                let best_nb =
                    self.find_best_mips_neighbor(query, query_norm, &neighbors, curr_ip, curr_ep);
                if best_nb == curr_ep {
                    break;
                }
                curr_ep = best_nb;
            }
        }
        curr_ep
    }

    /// 阶段 2：第 0 层 beam search。
    ///
    /// 以最小堆维护 top-ef 结果集，MIPS 上界剪枝跳过不可能进 top-k 的邻居，
    /// 当候选集顶端 ip 已小于结果集最差 ip 时提前终止。
    fn mips_layer0_beam(
        &self,
        query: &[f32],
        query_norm: f32,
        entry: NodeId,
        k: usize,
    ) -> BinaryHeap<IpNodeMin> {
        let entry_ip = match self.get_vector(entry) {
            Some(v) => inner_product(query, v),
            None => return BinaryHeap::new(),
        };
        let ef = super::effective_ef_search(self.config.ef_search).max(k);

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let mut candidates = BinaryHeap::<IpNodeMin>::new();
        // B96: 最小堆作结果集，peek/pop O(log n)。
        let mut result = BinaryHeap::<IpNodeMin>::new();

        visited.set(entry);
        candidates.push(IpNodeMin {
            ip: entry_ip,
            node_id: entry,
        });
        result.push(IpNodeMin {
            ip: entry_ip,
            node_id: entry,
        });

        while let Some(cand) = candidates.pop() {
            // 结果集已满且当前候选差于最差结果 → 提前终止。
            if result.len() >= k && cand.ip < result.peek().map_or(f32::MAX, |n| n.ip) {
                break;
            }
            let neighbors = match self.get_neighbors_layer(cand.node_id, 0) {
                Some(n) if !n.is_empty() => n,
                _ => continue,
            };
            self.expand_beam_neighbors(
                query,
                query_norm,
                &neighbors,
                &mut visited,
                &mut candidates,
                &mut result,
                ef,
                k,
            );
        }
        result
    }

    /// 在邻居中找内积最大的节点（贪心下降辅助）。
    ///
    /// 返回最佳节点 id；无更优邻居时返回传入的 `fallback` 初值。
    fn find_best_mips_neighbor(
        &self,
        query: &[f32],
        query_norm: f32,
        neighbors: &[NodeId],
        best_ip: f32,
        fallback: NodeId,
    ) -> NodeId {
        let mut best_nb = fallback;
        let mut best_ip = best_ip;
        for &nb in neighbors {
            let nb_vec = match self.get_vector(nb) {
                Some(v) => v,
                None => continue,
            };
            // MIPS 上界剪枝：|q·v| ≤ ||q|| * ||v||，低于当前最佳则跳过。
            if query_norm * norm(nb_vec) < best_ip {
                continue;
            }
            let ip = inner_product(query, nb_vec);
            if ip > best_ip {
                best_ip = ip;
                best_nb = nb;
            }
        }
        best_nb
    }

    /// beam search 邻居扩展（第 0 层辅助）。
    ///
    /// 对每个未访问邻居做 MIPS 上界剪枝，命中则压入候选集；
    /// 若可进 top-ef 则入结果集并驱逐最差者，保持 ef 上限。
    // HNSW MIPS 搜索需独立操作候选堆/结果堆/访问位集/query 范数，参数为算法本质需求
    #[allow(clippy::too_many_arguments)]
    fn expand_beam_neighbors(
        &self,
        query: &[f32],
        query_norm: f32,
        neighbors: &[NodeId],
        visited: &mut BitSet,
        candidates: &mut BinaryHeap<IpNodeMin>,
        result: &mut BinaryHeap<IpNodeMin>,
        ef: usize,
        k: usize,
    ) {
        for &nb in neighbors {
            if visited.set(nb) {
                continue;
            }
            let nb_vec = match self.get_vector(nb) {
                Some(v) => v,
                None => continue,
            };
            let min_result_ip = result.peek().map_or(f32::MAX, |n| n.ip);
            // 上界剪枝：结果已满且上界不优于最差结果 → 跳过。
            if result.len() >= k && query_norm * norm(nb_vec) <= min_result_ip {
                continue;
            }
            let ip = inner_product(query, nb_vec);
            candidates.push(IpNodeMin { ip, node_id: nb });
            // 可进 top-ef：入结果集，超限则驱逐最小者（O(log n)）。
            if result.len() < ef || ip > min_result_ip {
                result.push(IpNodeMin { ip, node_id: nb });
                while result.len() > ef {
                    result.pop();
                }
            }
        }
    }
}

/// 内积：`Σ a_i * b_i`。
#[inline]
fn inner_product(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// L2 范数：`sqrt(Σ x_i²)`。
#[inline]
fn norm(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

/// 将 beam search 的最小堆结果转换为对外 `(VectorId, 负距离)` 列表。
///
/// 步骤：过滤悬空节点（由 `node_id_of` 解析）→ 按 ip 降序 → 截断到 k → 取负
/// （与其它 search 方法的"距离越小越好"语义一致）。抽成关联函数便于复用。
fn heap_to_distance<F>(heap: BinaryHeap<IpNodeMin>, k: usize, node_id_of: F) -> Vec<(VectorId, f32)>
where
    F: Fn(NodeId) -> Option<VectorId>,
{
    let mut out: Vec<(VectorId, f32)> = heap
        .iter()
        .filter_map(|dn| Some((node_id_of(dn.node_id)?, dn.ip)))
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(k);
    out.iter_mut().for_each(|(_, d)| *d = -*d);
    out
}
