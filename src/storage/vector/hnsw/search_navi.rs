//! NaviX 自适应过滤搜索（VLDB 2025）
//!
//! 实现成熟度: [Partial]
//!
//! 在极端选择率下传统 FAVOR over-fetch 策略效率极低。
//! NaviX 提出自适应局部选择性算法：
//! - 高选择率（>10%）：over-fetch 策略高效，正常搜索
//! - 低选择率（<1%）：切换为"过滤优先"策略
//! - 极低选择率（<0.1%）：退化为暴力搜索

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// NaviX 自适应过滤搜索
    ///
    /// 动态估算当前过滤选择率，根据选择率自动选择最优搜索策略：
    /// 1. 极低选择率（<0.1%）：暴力搜索
    /// 2. 低选择率（0.1%-5%）：过滤优先搜索
    /// 3. 高选择率（>5%）：标准 FAVOR over-fetch
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let total = self.id_map.len();
        if total == 0 {
            return vec![];
        }

        // 阶段 1：快速估算选择率
        // L34 修复：使用跨步采样而非前 N 个节点，避免插入顺序导致的采样偏差
        let sample_size = total.min(256);
        let stride = (total / sample_size).max(1);
        let passed = (0..sample_size)
            .filter_map(|i| {
                // 按固定步长跨节点采样，覆盖整个索引范围
                let node_idx = i * stride;
                let node = self.nodes.get(node_idx)?.as_ref()?;
                Some(filter(node.id))
            })
            .filter(|&p| p)
            .count();
        let selectivity = passed as f32 / sample_size as f32;

        // 阶段 2：根据选择率选择搜索策略
        if selectivity < 0.001 {
            self.brute_force_filtered(query, k, &filter)
        } else if selectivity < 0.05 {
            self.filtered_priority_search(query, k, &filter)
        } else {
            self.search_filtered(query, k, &filter)
        }
    }

    /// 暴力过滤搜索（NaviX 极低选择率策略）
    ///
    /// 遍历所有向量，只返回满足过滤条件的 top-K。
    fn brute_force_filtered<F>(&self, query: &[f32], k: usize, filter: &F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let mut results: Vec<(VectorId, f32)> = self
            .nodes
            .iter()
            .filter_map(|opt_node| {
                let node = opt_node.as_ref()?;
                if !filter(node.id) {
                    return None;
                }
                let dist =
                    super::super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, dist))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 过滤优先搜索（NaviX 低选择率策略）
    ///
    /// 从满足过滤条件的节点开始搜索，只在满足过滤的节点间跳转。
    /// 比标准 FAVOR 更高效，因为避免了大量无效的候选收集。
    fn filtered_priority_search<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: &F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        use super::super::distance::{DistNode, DistNodeMin};
        use crate::storage::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        // 找到一个满足过滤的起始节点
        let start_node = match self.find_filtered_start_node(filter) {
            Some(idx) => idx,
            None => return vec![],
        };

        let start_dist = match self.get_vector(start_node) {
            Some(v) => super::super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(start_node);
        candidates.push(DistNodeMin {
            dist: start_dist,
            node_id: start_node,
        });
        if let Some(Some(node)) = self.nodes.get(start_node as usize)
            && filter(node.id)
        {
            result.push(DistNode {
                dist: start_dist,
                node_id: start_node,
            });
        }

        let ef = (super::effective_ef_search(self.config.ef_search) * 5).max(k * 10);

        while let Some(cand) = candidates.pop() {
            if self.should_stop_filtered_search(&result, &cand, ef) {
                break;
            }
            self.expand_filtered_neighbors(
                cand.node_id,
                query,
                filter,
                &mut visited,
                &mut candidates,
                &mut result,
                k,
            );
        }

        self.collect_filtered_results(&result, k)
    }

    /// 查找第一个满足过滤条件的节点作为搜索起点
    fn find_filtered_start_node<F>(&self, filter: &F) -> Option<NodeId>
    where
        F: Fn(VectorId) -> bool,
    {
        self.nodes
            .iter()
            .enumerate()
            .find(|(_, opt)| opt.as_ref().is_some_and(|n| filter(n.id)))
            .map(|(idx, _)| idx as NodeId)
    }

    /// 判断过滤搜索是否应停止（结果已满且候选距离远超当前最远）
    ///
    /// 当结果集大小达到 ef 且候选距离超过当前最远距离的 1.5 倍时停止，
    /// 避免在低选择率下持续收集大量无效候选。
    fn should_stop_filtered_search(
        &self,
        result: &std::collections::BinaryHeap<super::super::distance::DistNode>,
        cand: &super::super::distance::DistNodeMin,
        ef: usize,
    ) -> bool {
        if result.len() < ef {
            return false;
        }
        let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
        cand.dist > furthest * 1.5
    }

    /// 扩展单个候选的邻居：遍历邻居并入队候选/结果集
    ///
    /// 邻居满足过滤条件时同时进入结果集（按 k*3 容量维护）。
    // HNSW 过滤搜索需独立操作候选堆/结果堆/访问位集/过滤谓词，参数为算法本质需求
    #[allow(clippy::too_many_arguments)]
    fn expand_filtered_neighbors<F>(
        &self,
        node_id: NodeId,
        query: &[f32],
        filter: &F,
        visited: &mut crate::storage::vector::hnsw_ops::BitSet,
        candidates: &mut std::collections::BinaryHeap<super::super::distance::DistNodeMin>,
        result: &mut std::collections::BinaryHeap<super::super::distance::DistNode>,
        k: usize,
    ) where
        F: Fn(VectorId) -> bool,
    {
        if let Some(neighbors) = self.get_neighbors_layer(node_id, 0)
            && !neighbors.is_empty()
        {
            for &nb in &neighbors {
                self.try_add_filtered_candidate(nb, query, filter, visited, candidates, result, k);
            }
        }
    }

    /// 尝试将单个邻居加入过滤搜索的候选集，满足过滤则同时加入结果集
    // HNSW 过滤搜索需独立操作候选堆/结果堆/访问位集/过滤谓词，参数为算法本质需求
    #[allow(clippy::too_many_arguments)]
    fn try_add_filtered_candidate<F>(
        &self,
        nb: NodeId,
        query: &[f32],
        filter: &F,
        visited: &mut crate::storage::vector::hnsw_ops::BitSet,
        candidates: &mut std::collections::BinaryHeap<super::super::distance::DistNodeMin>,
        result: &mut std::collections::BinaryHeap<super::super::distance::DistNode>,
        k: usize,
    ) where
        F: Fn(VectorId) -> bool,
    {
        use super::super::distance::{DistNode, DistNodeMin};

        if visited.set(nb) {
            return;
        }
        let v = match self.get_vector(nb) {
            Some(v) => v,
            None => return,
        };
        let dist = super::super::distance::distance(query, v, self.config.metric);

        candidates.push(DistNodeMin { dist, node_id: nb });

        if let Some(Some(node)) = self.nodes.get(nb as usize)
            && filter(node.id)
        {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() < k * 3 || dist < furthest {
                result.push(DistNode { dist, node_id: nb });
                if result.len() > k * 3 {
                    result.pop();
                }
            }
        }
    }

    /// 收集过滤搜索结果并按距离排序、截断至 k 个
    fn collect_filtered_results(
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
