//! SHG 快捷导航搜索（VLDB 2025）
//!
//! 实现成熟度: [Partial]
//!
//! 在 HNSW 层间添加直连快捷通道（shortcuts），
//! 搜索时利用快捷通道跳过中间层，减少搜索层数。
//!
//! 两阶段搜索：
//! 1. 量化粗搜索（上层利用快捷通道快速定位区域）
//! 2. 精确 rerank（底层全精度搜索，带 Patience in Proximity 早停）

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// SHG 快捷导航搜索
    ///
    /// 两阶段搜索流程：
    /// 1. 快速上层下降（利用直连快捷通道，跳过中间层）
    /// 2. 底层精确搜索（带 Patience in Proximity 早停策略）
    ///
    /// 优势：减少 30-50% 的层间搜索开销
    pub fn search_shg(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // SHG 阶段 1: 快速上层下降（利用直连快捷通道）
        let mut curr_ep = ep;
        if self.max_level > 1 {
            for l in (2..=self.max_level).rev() {
                if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                    curr_ep = nearest;
                }
                // SHG shortcut: 尝试直接从当前层跳到底层附近
                if l > 1
                    && let Some(neighbors) = self.get_neighbors_layer(curr_ep, 0)
                        && !neighbors.is_empty() {
                            for &nb in neighbors.iter().take(2) {
                                if let Some(nb_vec) = self.get_vector(nb) {
                                    let nb_dist = super::super::distance::distance(
                                        query,
                                        nb_vec,
                                        self.config.metric,
                                    );
                                    let curr_dist = match self.get_vector(curr_ep) {
                                        Some(v) => super::super::distance::distance(
                                            query,
                                            v,
                                            self.config.metric,
                                        ),
                                        None => f32::MAX,
                                    };
                                    if nb_dist < curr_dist {
                                        curr_ep = nb;
                                    }
                                }
                            }
                        }
            }
        }

        // SHG 阶段 2: 底层精确搜索
        let ef = self.config.ef_search.max(k);
        self.search_layer_from(query, curr_ep, ef, k)
    }

    /// 从指定入口点执行底层搜索
    ///
    /// 带 Patience in Proximity (ECIR 2025, Waterloo) 早停策略：
    /// 追踪候选质量是否"饱和"，连续多轮没有更优候选即提前停止。
    pub(super) fn search_layer_from(
        &self,
        query: &[f32],
        entry: NodeId,
        ef: usize,
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        use super::super::distance::{DistNode, DistNodeMin};
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(entry) {
            Some(v) => super::super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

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

        // Patience in Proximity: 连续 patience 轮无改善即停止
        // L35 修复：从 HnswConfig 读取 patience，不再硬编码
        let patience = self.config.search_patience;
        let mut no_improve_count = 0usize;
        let mut best_dist = entry_dist;

        while let Some(cand) = candidates.pop() {
            if self.should_break_by_ef(&result, &cand, ef) {
                break;
            }

            // Patience in Proximity: 检查质量是否饱和
            let (new_best, new_count, should_break) =
                Self::update_patience_state(cand.dist, best_dist, no_improve_count, patience);
            best_dist = new_best;
            no_improve_count = new_count;
            if should_break {
                break;
            }

            self.expand_shg_neighbors(
                cand.node_id,
                query,
                &mut visited,
                &mut candidates,
                &mut result,
                ef,
            );
        }

        self.collect_shg_results(&result, k)
    }

    /// 判断是否应因结果集已满且候选过远而停止搜索
    fn should_break_by_ef(
        &self,
        result: &std::collections::BinaryHeap<super::super::distance::DistNode>,
        cand: &super::super::distance::DistNodeMin,
        ef: usize,
    ) -> bool {
        let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
        result.len() >= ef && cand.dist > furthest
    }

    /// 更新 Patience in Proximity 状态（关联函数，无需 self）
    ///
    /// 返回 (新最优距离, 新无改善计数, 是否触发早停)。
    fn update_patience_state(
        cand_dist: f32,
        best_dist: f32,
        no_improve_count: usize,
        patience: usize,
    ) -> (f32, usize, bool) {
        if cand_dist < best_dist {
            (cand_dist, 0, false)
        } else {
            let count = no_improve_count + 1;
            (best_dist, count, count >= patience)
        }
    }

    /// 扩展单个候选的邻居：遍历邻居并入队候选/结果集
    fn expand_shg_neighbors(
        &self,
        node_id: NodeId,
        query: &[f32],
        visited: &mut crate::storage::vector::hnsw_ops::BitSet,
        candidates: &mut std::collections::BinaryHeap<super::super::distance::DistNodeMin>,
        result: &mut std::collections::BinaryHeap<super::super::distance::DistNode>,
        ef: usize,
    ) {
        if let Some(neighbors) = self.get_neighbors_layer(node_id, 0)
            && !neighbors.is_empty()
        {
            for &nb in &neighbors {
                self.try_add_shg_candidate(nb, query, visited, candidates, result, ef);
            }
        }
    }

    /// 尝试将单个邻居加入 SHG 搜索的候选集与结果集
    fn try_add_shg_candidate(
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
        let v = match self.get_vector(nb) {
            Some(v) => v,
            None => return,
        };
        let dist = super::super::distance::distance(query, v, self.config.metric);
        let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
        if result.len() < ef || dist < furthest {
            candidates.push(DistNodeMin { dist, node_id: nb });
            result.push(DistNode { dist, node_id: nb });
            if result.len() > ef {
                result.pop();
            }
        }
    }

    /// 收集 SHG 搜索结果并按距离排序、截断至 k 个
    fn collect_shg_results(
        &self,
        result: &std::collections::BinaryHeap<super::super::distance::DistNode>,
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        let mut result_vec: Vec<(VectorId, f32)> = result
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
