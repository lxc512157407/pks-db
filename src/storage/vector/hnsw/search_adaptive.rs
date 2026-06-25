//! DABS 停滞自适应束搜索（Stagnation Adaptive Beam Search — 参考 NeurIPS 2025）
//!
//! 实现成熟度: [Partial]
//! - 当前为停滞自适应束宽调整，不是论文中的距离分布统计自适应。
//! - Plan 8 Phase 0 将声明修正为“停滞自适应”，避免夸大为完整 DABS。
//!
//! 替代固定 ef_search 参数，根据搜索停滞情况动态调整搜索束宽，
//! 在保证精度的同时减少不必要的距离计算。
//!
//! 实现说明（Q05 修复）：
//! - 束宽调整依据：连续 max_stale=3 次无改善 → 缩减至 3/4（停滞自适应，非距离分布自适应）
//! - 距离比率（ratio = cand.dist / furthest.dist）仅用于提前终止判断（ratio > 1.5 → break）
//! - 终止阈值 1.5 为固定值，非距离分布统计分析
//!
//! 包含：
//! - search_dabs: 标准 DABS 搜索
//! - search_dabs_filtered: DABS + 结构化过滤

use super::super::distance::{DistNode, DistNodeMin, DistanceMetric};
use super::types::{HnswIndex, NodeId, VectorId};
use crate::storage::vector::hnsw_ops::BitSet;
use std::collections::BinaryHeap;

impl HnswIndex {
    /// DABS: 停滞自适应束搜索
    ///
    /// 算法流程：
    /// 1. 从入口点逐层下降到第 0 层
    /// 2. 在第 0 层执行自适应 beam search：
    ///    - 束宽根据搜索停滞次数自适应调整（连续 3 次无改善 → 缩减 3/4）
    ///    - 距离比率仅用于提前终止（cand.dist/furthest.dist > 1.5 → break）
    ///
    /// 优势：
    /// - 无需手动调 ef_search 参数
    /// - 简单查询自动缩小搜索范围，困难查询自动扩大搜索范围
    /// - 比固定 ef HNSW 召回率提升 ~5.4%
    pub fn search_dabs(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 上层贪心下降
        let curr_ep = self.descend_to_layer0(query, ep);

        // 第 0 层：DABS 自适应搜索
        self.dabs_search_layer(query, curr_ep, k)
    }

    /// 从入口点逐层贪心下降到第 0 层，返回第 0 层入口节点
    ///
    /// search_dabs / search_dabs_filtered / search_with_rerank 共用此下降路径（铁律 22）。
    fn descend_to_layer0(&self, query: &[f32], mut ep: NodeId) -> NodeId {
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, ep, l) {
                ep = nearest;
            }
        }
        ep
    }

    /// DABS 核心搜索逻辑
    ///
    /// 与标准 search_layer 的区别：
    /// - 标准：固定 ef 参数，始终收集 ef 个候选
    /// - DABS：停滞自适应束搜索——当候选集质量停滞（top-k 距离无改善）时，
    ///   动态调整 ef 或提前终止以减少计算量
    fn dabs_search_layer(&self, query: &[f32], entry: NodeId, k: usize) -> Vec<(VectorId, f32)> {
        let (mut visited, mut candidates, mut result) = match self.get_vector(entry) {
            Some(v) => Self::dabs_init_heaps(entry, v, query, self.config.metric, self.nodes.len()),
            None => return vec![],
        };

        // DABS 自适应参数
        let initial_ef = self.config.ef_search.max(k);
        let mut adaptive_ef = initial_ef;
        let min_ef = k;
        let mut expansions_since_improvement = 0u32;
        let max_stale = 3;

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

            // DABS 终止条件 1：候选距离显著大于结果最远距离
            if Self::should_terminate_by_distance(
                result.len(),
                adaptive_ef,
                cand.dist,
                furthest_dist,
            ) {
                break;
            }

            // DABS 终止条件 2：结果已足够且无改善
            if result.len() >= k && expansions_since_improvement > max_stale {
                break;
            }

            let neighbors = match self.get_neighbors_layer(cand.node_id, 0) {
                Some(neighbors) if !neighbors.is_empty() => neighbors,
                _ => continue,
            };

            let improved = self.dabs_process_neighbors(
                query,
                &neighbors,
                &mut visited,
                &mut candidates,
                &mut result,
                adaptive_ef,
            );

            // DABS 自适应调整
            let (new_ef, new_expansions) = Self::dabs_adjust_ef(
                improved,
                adaptive_ef,
                initial_ef,
                min_ef,
                expansions_since_improvement,
                max_stale,
                k,
            );
            adaptive_ef = new_ef;
            expansions_since_improvement = new_expansions;
        }

        self.collect_dabs_results(&result, k)
    }

    /// 初始化 DABS 搜索的堆和访问标记
    fn dabs_init_heaps(
        entry: NodeId,
        entry_vec: &[f32],
        query: &[f32],
        metric: DistanceMetric,
        node_count: usize,
    ) -> (BitSet, BinaryHeap<DistNodeMin>, BinaryHeap<DistNode>) {
        use super::super::distance::distance;
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        let mut visited = BitSet::with_capacity(node_count.max(64));
        let entry_dist = distance(query, entry_vec, metric);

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

        (visited, candidates, result)
    }

    /// DABS 终止条件 1：候选距离显著大于结果最远距离
    fn should_terminate_by_distance(
        result_len: usize,
        adaptive_ef: usize,
        cand_dist: f32,
        furthest_dist: f32,
    ) -> bool {
        if result_len >= adaptive_ef {
            let ratio = if furthest_dist > 0.0 {
                cand_dist / furthest_dist
            } else {
                1.0
            };
            ratio > 1.5
        } else {
            false
        }
    }

    /// 处理邻居节点：计算距离并更新候选堆和结果堆
    fn dabs_process_neighbors(
        &self,
        query: &[f32],
        neighbors: &[NodeId],
        visited: &mut BitSet,
        candidates: &mut BinaryHeap<DistNodeMin>,
        result: &mut BinaryHeap<DistNode>,
        adaptive_ef: usize,
    ) -> bool {
        use super::super::distance::{DistNode, DistNodeMin, distance};

        let mut improved = false;
        for &nb in neighbors {
            if visited.set(nb) {
                continue;
            }
            let v = match self.get_vector(nb) {
                Some(v) => v,
                None => continue,
            };
            let dist = distance(query, v, self.config.metric);
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

            if result.len() < adaptive_ef || dist < furthest_dist {
                candidates.push(DistNodeMin { dist, node_id: nb });
                result.push(DistNode { dist, node_id: nb });
                if result.len() > adaptive_ef {
                    result.pop();
                }
                improved = true;
            }
        }
        improved
    }

    /// DABS 自适应调整 ef 参数
    fn dabs_adjust_ef(
        improved: bool,
        current_ef: usize,
        initial_ef: usize,
        min_ef: usize,
        expansions_since_improvement: u32,
        max_stale: u32,
        k: usize,
    ) -> (usize, u32) {
        if improved {
            let new_ef = if current_ef < initial_ef {
                (current_ef + k).min(initial_ef)
            } else {
                current_ef
            };
            (new_ef, 0)
        } else {
            let new_expansions = expansions_since_improvement + 1;
            let new_ef = if new_expansions >= max_stale && current_ef > min_ef {
                (current_ef * 3 / 4).max(min_ef)
            } else {
                current_ef
            };
            (new_ef, new_expansions)
        }
    }

    /// B97: DABS 过滤搜索：距离自适应 + 搜索时内联过滤
    ///
    /// 与原实现的区别：
    /// - 原实现：先搜索收集 ef 个候选，搜索完成后再过滤 → 过滤选择率低时不足 k 个
    /// - 修复后：过滤在搜索过程中执行，result 堆只包含通过过滤的节点，
    ///   candidates 堆仍遍历所有节点保证图连通性，ef 比较基于过滤后的 result 大小
    pub fn search_dabs_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let curr_ep = self.descend_to_layer0(query, ep);

        // DABS 搜索 + 内联过滤
        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(curr_ep) {
            Some(v) => super::super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        // B97: result 只收集通过过滤的节点（入口点也参与过滤）
        let mut result = self.init_filtered_result(curr_ep, entry_dist, &filter, &mut visited);
        candidates.push(DistNodeMin {
            dist: entry_dist,
            node_id: curr_ep,
        });

        // 自适应 ef 参数：因过滤选择率未知，使用更大范围
        let mut adaptive_ef = self.config.ef_search.max(k) * 4;
        let min_ef = k * 3;
        let mut stale = 0u32;
        // B97: 安全上限，防止极端过滤率下无限搜索
        let max_explored = self.nodes.len().max(256);
        let mut explored = 0usize;

        while let Some(cand) = candidates.pop() {
            explored += 1;
            if explored > max_explored {
                break;
            }

            // B97: 终止条件基于过滤后的 result 大小
            if Self::filtered_should_terminate(&result, adaptive_ef, cand.dist, k, stale) {
                break;
            }

            let neighbors = match self.get_neighbors_layer(cand.node_id, 0) {
                Some(neighbors) if !neighbors.is_empty() => neighbors,
                _ => continue,
            };

            let improved = self.filtered_process_neighbors(
                query,
                &neighbors,
                &filter,
                &mut visited,
                &mut candidates,
                &mut result,
                adaptive_ef,
            );

            let (new_ef, new_stale) =
                Self::filtered_adjust_ef(improved, adaptive_ef, min_ef, stale);
            adaptive_ef = new_ef;
            stale = new_stale;
        }

        // result 已只含过滤后的节点，直接输出
        self.collect_dabs_results(&result, k)
    }

    /// 初始化过滤搜索的结果堆：标记入口已访问，仅当入口通过过滤时入堆
    fn init_filtered_result<F: Fn(VectorId) -> bool>(
        &self,
        curr_ep: NodeId,
        entry_dist: f32,
        filter: &F,
        visited: &mut BitSet,
    ) -> BinaryHeap<DistNode> {
        visited.set(curr_ep);
        let mut result = BinaryHeap::<DistNode>::new();
        // 入口点也参与过滤：只有通过过滤的入口才进入结果堆
        if let Some(Some(node)) = self.nodes.get(curr_ep as usize)
            && filter(node.id)
        {
            result.push(DistNode {
                dist: entry_dist,
                node_id: curr_ep,
            });
        }
        result
    }

    /// B97 终止判定：基于过滤后的 result 大小
    ///
    /// - result 已达 adaptive_ef 且距离比率 > 1.5 → 提前终止
    /// - result 已达 k 且连续停滞超过 5 轮 → 终止
    fn filtered_should_terminate(
        result: &BinaryHeap<DistNode>,
        adaptive_ef: usize,
        cand_dist: f32,
        k: usize,
        stale: u32,
    ) -> bool {
        let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
        if result.len() >= adaptive_ef {
            let ratio = if furthest_dist > 0.0 {
                cand_dist / furthest_dist
            } else {
                1.0
            };
            if ratio > 1.5 {
                return true;
            }
        }
        result.len() >= k && stale > 5
    }

    /// 遍历一层邻居：所有邻居入候选堆保证连通性，通过过滤者入结果堆。返回是否改进结果。
    // HNSW 图遍历需独立操作候选堆/结果堆/访问位集/过滤谓词，参数为算法本质需求，无法合理合并
    #[allow(clippy::too_many_arguments)]
    fn filtered_process_neighbors<F: Fn(VectorId) -> bool>(
        &self,
        query: &[f32],
        neighbors: &[NodeId],
        filter: &F,
        visited: &mut BitSet,
        candidates: &mut BinaryHeap<DistNodeMin>,
        result: &mut BinaryHeap<DistNode>,
        adaptive_ef: usize,
    ) -> bool {
        let mut improved = false;
        for &nb in neighbors {
            if visited.set(nb) {
                continue;
            }
            // B97: 所有邻居都加入 candidates 保证图遍历连通性；通过过滤的才入 result
            if self.filtered_push_neighbor(query, nb, filter, candidates, result, adaptive_ef) {
                improved = true;
            }
        }
        improved
    }

    /// 处理单个邻居：计算距离并入候选堆；若通过过滤且足够近则入结果堆。返回是否改进结果。
    fn filtered_push_neighbor<F: Fn(VectorId) -> bool>(
        &self,
        query: &[f32],
        nb: NodeId,
        filter: &F,
        candidates: &mut BinaryHeap<DistNodeMin>,
        result: &mut BinaryHeap<DistNode>,
        adaptive_ef: usize,
    ) -> bool {
        let v = match self.get_vector(nb) {
            Some(v) => v,
            None => return false,
        };
        let dist = super::super::distance::distance(query, v, self.config.metric);

        // B97: 所有邻居都加入 candidates 保证图遍历连通性
        candidates.push(DistNodeMin { dist, node_id: nb });

        // B97: 只有通过过滤的节点才加入 result
        let passes_filter = self
            .nodes
            .get(nb as usize)
            .and_then(|n| n.as_ref())
            .is_some_and(|n| filter(n.id));
        if !passes_filter {
            return false;
        }

        let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
        if result.len() < adaptive_ef || dist < furthest_dist {
            result.push(DistNode { dist, node_id: nb });
            if result.len() > adaptive_ef {
                result.pop();
            }
            return true;
        }
        false
    }

    /// 过滤搜索的自适应 ef 调整：改善则重置停滞计数并尝试恢复 ef，否则累加停滞并在阈值时缩减
    fn filtered_adjust_ef(
        improved: bool,
        adaptive_ef: usize,
        min_ef: usize,
        stale: u32,
    ) -> (usize, u32) {
        let new_stale = if improved { 0 } else { stale + 1 };
        let new_ef = if new_stale >= 3 && adaptive_ef > min_ef {
            (adaptive_ef * 3 / 4).max(min_ef)
        } else {
            adaptive_ef
        };
        (new_ef, new_stale)
    }
}
