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
        let ef = super::effective_ef_search(self.config.ef_search).max(k);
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
        use crate::vector::hnsw_ops::BitSet;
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
        visited: &mut crate::vector::hnsw_ops::BitSet,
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

        final_results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        final_results.truncate(k);
        final_results
    }

    /// 对单个候选执行精确 rerank（B134: 支持已驱逐向量的外部加载）
    ///
    /// 节点向量存在则直接计算；已驱逐则通过 vector_loader 回调按需加载。
    fn rerank_single_candidate_leann(&self, query: &[f32], nid: NodeId) -> Option<(VectorId, f32)> {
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

// ────────────────── LEANN 覆盖测试 ──────────────────

#[cfg(test)]
mod search_leann_tests {
    use super::super::types::{HnswConfig, HnswIndex, HnswNode};
    use super::*;

    /// 构造带节点与 PQ 结构的最小索引（手动布线，不经 enable_pq 的 256 样本门槛）
    fn make_index_with_pq() -> HnswIndex {
        let config = HnswConfig {
            m: 4,
            m0: 8,
            ef_construction: 32,
            ef_search: 8,
            level_mult: 1.0 / (4.0f64).ln(),
            metric: crate::storage::vector::distance::DistanceMetric::L2,
            dim: 4,
            pq_m: 2,
            search_patience: 3,
        };
        let mut idx = HnswIndex::new(config);

        // 两个节点：向量 + PQ 码（[0,1]）
        for (vid, vec) in [(0u64, vec![1.0f32, 1.0, 1.0, 1.0]), (1u64, vec![5.0, 5.0, 5.0, 5.0])] {
            let node = HnswNode {
                id: vid,
                vector: vec.clone(),
                pq_code: Some(vec![0u8, 1u8]),
                neighbors_flat: vec![],
                neighbor_offsets: vec![0, 0],
                level: 0,
                neighbors_compressed: false,
            };
            idx.nodes.push(Some(node));
            idx.id_map.insert(vid, vid as u32);
        }
        idx.entry_point = Some(0);
        idx.max_level = 0;

        // 2 子空间 × 2 中心，全零中心（距离可预期）
        idx.pq_codebooks = Some(vec![
            vec![vec![0.0, 0.0], vec![0.0, 0.0]],
            vec![vec![0.0, 0.0], vec![0.0, 0.0]],
        ]);
        idx
    }

    /// pq_distance_by_node：无码本 None / 有码本有码 Some 有限
    #[test]
    fn pq_distance_by_node_guards() {
        let mut idx = make_index_with_pq();
        let q = [1.0f32, 1.0, 1.0, 1.0];

        let d = idx.pq_distance_by_node(0, &q).expect("有码本有码");
        assert!(d.is_finite() && d >= 0.0);

        idx.pq_codebooks = None;
        assert!(idx.pq_distance_by_node(0, &q).is_none(), "无码本 None");
        assert!(idx.pq_distance_by_node(99, &q).is_none(), "未知节点 None");
    }

    /// leann_evict_vectors：有 PQ 码的驱逐+计数；空码/无码不驱逐
    #[test]
    fn evict_only_pq_coded_nodes() {
        let mut idx = make_index_with_pq();
        // 追加一个无 PQ 码节点
        let plain = HnswNode {
            id: 9,
            vector: vec![2.0, 2.0, 2.0, 2.0],
            pq_code: None,
            neighbors_flat: vec![],
            neighbor_offsets: vec![0, 0],
            level: 0,
            neighbors_compressed: false,
        };
        idx.nodes.push(Some(plain));

        let evicted = idx.leann_evict_vectors();
        assert_eq!(evicted, 2, "仅 2 个有码节点被驱逐");
        assert_eq!(idx.leann_evicted_count(), 2, "累计计数");
        assert!(idx.nodes[0].as_ref().unwrap().vector.is_empty(), "节点 0 向量已清");
        assert!(!idx.nodes[2].as_ref().unwrap().vector.is_empty(), "无码节点保留向量");

        // 再跑一遍：已驱逐（空向量）不再计入
        assert_eq!(idx.leann_evict_vectors(), 0, "幂等");
        assert_eq!(idx.leann_evicted_count(), 2);
    }

    /// search_leann：无 PQ 码本回退普通 search（不 panic 且有结果）
    #[test]
    fn search_leann_fallback_without_pq() {
        let mut idx = make_index_with_pq();
        idx.pq_codebooks = None;
        let r = idx.search_leann(&[1.0, 1.0, 1.0, 1.0], 2);
        assert!(!r.is_empty(), "回退普通 search 有结果");
    }

    /// search_leann：空索引（无入口点）→ 空
    #[test]
    fn search_leann_empty_index() {
        let config = HnswConfig {
            m: 4, m0: 8, ef_construction: 32, ef_search: 8,
            level_mult: 1.0, metric: crate::storage::vector::distance::DistanceMetric::L2,
            dim: 4, pq_m: 2, search_patience: 3,
        };
        let mut idx = HnswIndex::new(config);
        idx.pq_codebooks = Some(vec![]);
        assert!(idx.search_leann(&[1.0, 1.0, 1.0, 1.0], 2).is_empty());
    }

    /// vector_loader 注入：驱逐后 rerank 经 loader 恢复精确距离
    #[test]
    fn evicted_vector_rerank_via_loader() {
        let mut idx = make_index_with_pq();
        let original: Vec<Vec<f32>> = idx
            .nodes
            .iter()
            .filter_map(|n| n.as_ref().map(|n| n.vector.clone()))
            .collect();

        idx.leann_evict_vectors();

        // loader 按 id 返回原向量
        let orig0 = original[0].clone();
        let orig1 = original[1].clone();
        idx.set_vector_loader(move |vid| match vid {
            0 => Some(orig0.clone()),
            1 => Some(orig1.clone()),
            _ => None,
        });

        // 查询与节点 0 相同 → entry（孤立无邻居）是唯一候选，rerank 距离≈0
        let r = idx.search_leann(&[1.0, 1.0, 1.0, 1.0], 2);
        assert_eq!(r.len(), 1, "孤立 entry 是唯一候选（无邻居可扩展）");
        assert_eq!(r[0].0, 0, "entry 居首");
        assert!(r[0].1 < 1e-5, "自距离≈0（loader 恢复生效），实际 {}", r[0].1);
    }

    /// loader 返回 None（驱逐且不可恢复）→ 该候选被过滤不 panic
    #[test]
    fn evicted_without_loader_falls_out() {
        let mut idx = make_index_with_pq();
        idx.leann_evict_vectors();
        // 不设 loader → 全部候选恢复失败 → 空结果
        let r = idx.search_leann(&[1.0, 1.0, 1.0, 1.0], 2);
        assert!(r.is_empty(), "驱逐+无 loader → rerank 全滤");
    }
}
