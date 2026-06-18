//! HNSW 标准搜索和 FAVOR 过滤搜索
//!
//! 标准搜索（search）：Ada-ef 动态 ef 计算 + 多层贪心下降 + 底层 beam search
//! FAVOR 过滤搜索（search_filtered）：向量搜索 + 结构化过滤融合（SIGMOD 2026）

use super::types::{HnswIndex, VectorId};

impl HnswIndex {
    /// Ada-ef (SIGMOD 2026, Waterloo): 分布感知动态 ef 计算
    ///
    /// 核心思想：
    /// - 采样少量数据向量，计算与查询的距离分布
    /// - 如果查询附近有很多近邻（密集区域）→ 小 ef 即可
    /// - 如果查询附近很稀疏 → 需要大 ef 才能找到足够结果
    /// - 查询评分机制区分"简单查询"和"困难查询"
    ///
    /// 延迟降 4x，召回率保持不变
    pub(super) fn compute_ada_ef(&self, query: &[f32], k: usize) -> usize {
        use smallvec::SmallVec;

        let base_ef = self.config.ef_search;

        // 采样计算距离分布
        let sample_size = 50.min(self.nodes.len());
        if sample_size == 0 {
            return base_ef;
        }

        let live_count = self.id_map.len();
        // OPT-8: SmallVec 栈上分配，避免每次查询的堆分配
        //
        // 采样最多 50 个距离（200 字节），用 SmallVec<[f32; 64]>（256 字节）
        // 完全在栈上，消除堆分配开销。这是每次查询的热路径。
        let mut distances: SmallVec<[f32; 64]> = SmallVec::with_capacity(sample_size);
        for sample_idx in 0..sample_size {
            let target_rank = sample_idx * live_count / sample_size;
            if let Some(node) = self
                .nodes
                .iter()
                .filter_map(|node_opt| node_opt.as_ref())
                .nth(target_rank)
            {
                // OPT-3: 启用 neon feature 时使用 NEON 加速距离计算
                #[cfg(feature = "neon")]
                let dist = super::super::distance_neon(query, &node.vector, self.config.metric);
                #[cfg(not(feature = "neon"))]
                let dist =
                    super::super::distance::distance(query, &node.vector, self.config.metric);
                distances.push(dist);
            }
        }

        if distances.is_empty() {
            return base_ef;
        }

        // 排序计算分位数
        distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = distances.len();

        // 计算查询评分（query score）：
        // 评分 = 最近邻距离 / 中位距离
        // 评分低 → 简单查询（有很多近邻）→ 小 ef
        // 评分高 → 困难查询（近邻稀疏）→ 大 ef
        let nearest_dist = distances[0];
        let median_dist = distances[n / 2];

        if median_dist <= 0.0 {
            return base_ef;
        }

        let query_score = nearest_dist / median_dist;

        // 根据评分映射到 ef
        let ada_ef = if query_score < 0.3 {
            (k * 2).max(base_ef / 4)
        } else if query_score < 0.7 {
            base_ef
        } else {
            base_ef * 2
        };

        // 确保 ef >= k
        ada_ef.max(k)
    }

    /// 查询 top-K
    ///
    /// 使用 Ada-ef 动态计算最优 ef，多层贪心下降后在底层做 beam search。
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // Ada-ef (SIGMOD 2026): 动态计算最优 ef
        let ef = self.compute_ada_ef(query, k);

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        let candidates = self.search_layer(query, curr_ep, ef.max(k), 0);
        let mut result: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 使用指定 ef_search 搜索 top-K（用于自学习参数回灌）
    ///
    /// 与 search() 相同的搜索流程，但跳过 Ada-ef 动态计算，
    /// 直接使用外部传入的 ef_search 值，让 SelfLearning 推荐参数生效。
    pub fn search_with_ef(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
    ) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }
        let candidates = self.search_layer(query, curr_ep, ef_search.max(k), 0);
        let mut result: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// FAVOR 过滤搜索：向量搜索 + 结构化过滤融合（SIGMOD 2026）
    ///
    /// 智能路由：根据过滤选择率自动选择最优算法
    /// - 选择率 > 30%: search_filtered_overfetch（快，复用 search_layer）
    /// - 选择率 ≤ 30%: search_dabs_filtered（保证充足结果）
    pub fn search_filtered<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        // 采样估算过滤选择率
        let sample_size = 100.min(self.nodes.len());
        let matched = self
            .nodes
            .iter()
            .filter_map(|n| n.as_ref())
            .take(sample_size)
            .filter(|n| filter(n.id))
            .count();
        let selectivity = if sample_size > 0 {
            matched as f32 / sample_size as f32
        } else {
            1.0
        };

        // 智能路由：低选择率用内联过滤，高选择率用 overfetch
        if selectivity <= 0.3 {
            self.search_dabs_filtered(query, k, filter)
        } else {
            self.search_filtered_overfetch(query, k, filter)
        }
    }

    /// FAVOR 过滤搜索 - Overfetch 策略
    ///
    /// 搜索过程中实时剪枝，不满足过滤条件的节点不入候选集
    /// 适用于过滤选择率较高（>30%）的场景
    fn search_filtered_overfetch<F>(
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

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // B59: 过滤搜索同样使用 Ada-ef，并按过滤选择性适度扩展候选池
        let mut ef = self
            .compute_ada_ef(query, k)
            .max(self.config.ef_search)
            .max(k);
        let mut candidates = self.search_layer(query, curr_ep, ef, 0);
        for _ in 0..2 {
            let matched = candidates
                .iter()
                .filter_map(|dn| self.nodes.get(dn.node_id as usize)?.as_ref())
                .filter(|node| filter(node.id))
                .count();
            if matched >= k || ef >= self.nodes.len().max(k) {
                break;
            }
            ef = (ef * 2).min(self.nodes.len().max(k));
            candidates = self.search_layer(query, curr_ep, ef, 0);
        }

        // 过滤 + 精确距离
        let mut result: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                if filter(node.id) {
                    Some((node.id, dn.dist))
                } else {
                    None
                }
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }
}
