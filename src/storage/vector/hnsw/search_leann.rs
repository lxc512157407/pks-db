//! LEANN 低存储向量索引搜索（MLSys 2026）
//!
//! 实现成熟度: [Partial]
//!
//! 两阶段搜索策略，减少索引存储开销：
//! 1. 搜索阶段：用 PQ 近似距离做图遍历（不使用原始向量）
//! 2. Rerank 阶段：对候选集使用原始向量精确重排序
//!
//! B134: 已实现向量驱逐 + 外部加载接口。
//! 调用 `leann_evict_vectors()` 后，node.vector 被清空（仅保留 pq_code），
//! rerank 阶段通过 `vector_loader` 回调按需加载原始向量。
//! 索引内存减少 ≈ dim·4 bytes/vector（如 dim=768 → 3KB/vector → 50x vs PQ 8 bytes）。

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// LEANN 模式搜索
    ///
    /// 两阶段流程：
    /// 1. 用 PQ 近似距离做图遍历（不使用原始向量）
    /// 2. 对 top-K*2 候选使用原始向量精确 rerank
    ///
    /// B134: 当向量已驱逐（node.vector 为空）时，通过 vector_loader 回调按需加载。
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.is_pq_enabled() {
            return self.search(query, k);
        }

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 上层贪心下降（使用 PQ 近似距离）
        let curr_ep = self.descend_to_layer0_leann(query, ep);

        // 第 0 层 PQ 近似搜索（不使用原始向量）
        let ef = self.config.ef_search.max(k);
        let result = self.pq_search_layer0_leann(query, curr_ep, ef);

        // LEANN rerank：对候选使用原始向量精确重排序
        self.rerank_leann_candidates(query, result, k)
    }

    /// 上层贪心下降至第 0 层（每层用 PQ 近似距离做贪心搜索）
    fn descend_to_layer0_leann(&self, query: &[f32], ep: NodeId) -> NodeId {
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }
        curr_ep
    }

    /// 第 0 层 PQ 近似搜索（不使用原始向量）
    ///
    /// 返回按 PQ 近似距离维护的大小至多为 ef 的最大堆（DistNode，堆顶为最远候选）。
    fn pq_search_layer0_leann(
        &self,
        query: &[f32],
        curr_ep: NodeId,
        ef: usize,
    ) -> std::collections::BinaryHeap<super::super::distance::DistNode> {
        use super::super::distance::{DistNode, DistNodeMin};
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_pq_dist = match self.pq_distance_by_node(curr_ep, query) {
            Some(d) => d,
            None => return BinaryHeap::new(),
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

        while let Some(cand) = candidates.pop() {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() >= ef && cand.dist > furthest {
                break;
            }

            if let Some(neighbors) = self.get_neighbors_layer(cand.node_id, 0)
                && !neighbors.is_empty()
            {
                for &nb in &neighbors {
                    self.try_add_pq_candidate(
                        nb,
                        query,
                        &mut visited,
                        &mut candidates,
                        &mut result,
                        ef,
                    );
                }
            }
        }
        result
    }

    /// 尝试将单个邻居加入 PQ 搜索的候选集与结果集
    ///
    /// 已访问则跳过；计算 PQ 近似距离后，按 ef 容量维护结果堆。
    fn try_add_pq_candidate(
        &self,
        nb: NodeId,
        query: &[f32],
        visited: &mut crate::storage::vector::hnsw_ops::BitSet,
        candidates: &mut std::collections::BinaryHeap<super::super::distance::DistNodeMin>,
        result: &mut std::collections::BinaryHeap<super::super::distance::DistNode>,
        ef: usize,
    ) {
        use super::super::distance::{DistNode, DistNodeMin};

        if visited.set(nb) {
            return;
        }
        let pq_dist = match self.pq_distance_by_node(nb, query) {
            Some(d) => d,
            None => return,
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

    /// LEANN rerank：对 PQ 搜索候选集使用原始向量精确重排序
    ///
    /// 只对 top-K*2 候选 rerank 以控制精确距离计算开销。
    /// B134: 支持已驱逐向量的外部加载。
    fn rerank_leann_candidates(
        &self,
        query: &[f32],
        result: std::collections::BinaryHeap<super::super::distance::DistNode>,
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        let rerank_k = (k * 2).min(result.len());
        let mut rerank_candidates: Vec<(NodeId, f32)> =
            result.iter().map(|dn| (dn.node_id, dn.dist)).collect();
        rerank_candidates
            .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        rerank_candidates.truncate(rerank_k);

        // 用原始向量精确 rerank（B134: 支持已驱逐向量的外部加载）
        let mut final_results: Vec<(VectorId, f32)> = rerank_candidates
            .iter()
            .filter_map(|(nid, _)| self.rerank_single_candidate_leann(query, *nid))
            .collect();

        final_results
            .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        final_results.truncate(k);
        final_results
    }

    /// 对单个候选执行精确 rerank（B134: 支持已驱逐向量的外部加载）
    ///
    /// 节点向量存在则直接计算；已驱逐则通过 vector_loader 回调按需加载。
    fn rerank_single_candidate_leann(
        &self,
        query: &[f32],
        nid: NodeId,
    ) -> Option<(VectorId, f32)> {
        let node = self.nodes.get(nid as usize)?.as_ref()?;
        // B134: 如果向量已驱逐（空），通过 loader 按需加载
        if !node.vector.is_empty() {
            let exact_dist =
                super::super::distance::distance(query, &node.vector, self.config.metric);
            return Some((node.id, exact_dist));
        }
        // 外部加载 — 按需加载已驱逐的原始向量
        self.vector_loader
            .as_ref()
            .and_then(|loader| loader(node.id))
            .map(|v| {
                let dist = super::super::distance::distance(query, &v, self.config.metric);
                (node.id, dist)
            })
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

    /// B134: 设置外部向量加载器（用于 LEANN rerank 阶段按需加载已驱逐的向量）
    pub fn set_vector_loader<F>(&mut self, loader: F)
    where
        F: Fn(VectorId) -> Option<Vec<f32>> + Send + Sync + 'static,
    {
        self.vector_loader = Some(std::sync::Arc::new(loader));
    }

    /// B134: LEANN 向量驱逐 — 将有 PQ 编码的节点的原始向量清空，释放内存
    ///
    /// 驱逐后节点仅保留 pq_code 用于近似搜索。
    /// rerank 阶段通过 vector_loader 回调按需加载原始向量。
    /// 返回被驱逐的向量数量。
    pub fn leann_evict_vectors(&mut self) -> usize {
        let mut evicted = 0usize;
        for node in self.nodes.iter_mut().flatten() {
            // 只有当 PQ 编码存在且非空时才驱逐
            if node.pq_code.as_ref().is_some_and(|c| !c.is_empty()) && !node.vector.is_empty() {
                node.vector.clear();
                node.vector.shrink_to_fit();
                evicted += 1;
            }
        }
        self.leann_evicted_count += evicted;
        evicted
    }

    /// B134: 返回当前已驱逐的向量数量
    pub fn leann_evicted_count(&self) -> usize {
        self.leann_evicted_count
    }
}
