//! HNSW 标准搜索和 FAVOR 过滤搜索
//!
//! 实现成熟度: [Partial]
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

        let base_ef = super::effective_ef_search(self.config.ef_search);

        // 采样计算距离分布
        let sample_size = 50.min(self.nodes.len());
        if sample_size == 0 {
            return base_ef;
        }

        let live_count = self.id_map.len();
        if live_count == 0 {
            return base_ef;
        }
        // OPT-8: SmallVec 栈上分配，避免每次查询的堆分配
        //
        // 采样最多 50 个距离（200 字节），用 SmallVec<[f32; 64]>（256 字节）
        // 完全在栈上，消除堆分配开销。这是每次查询的热路径。
        let mut distances: SmallVec<[f32; 64]> = SmallVec::with_capacity(sample_size);
        // HNNSW2: 单次遍历步长采样，替代原先 .nth(target_rank) 的 O(target_rank) 查找。
        // 原实现总复杂度 O(sample_size × live_count)；修复后 O(live_count) 单次扫描。
        // 步长 = live_count / sample_size，对存活的节点按步长均匀采样。
        let stride = (live_count / sample_size).max(1);
        let mut live_idx = 0usize;
        for node_opt in &self.nodes {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            if live_idx.is_multiple_of(stride) && distances.len() < sample_size {
                // OPT-3: 启用 neon feature 时使用 NEON 加速距离计算
                #[cfg(feature = "neon")]
                let dist = super::super::distance_neon(query, &node.vector, self.config.metric);
                #[cfg(not(feature = "neon"))]
                let dist =
                    super::super::distance::distance(query, &node.vector, self.config.metric);
                distances.push(dist);
            }
            live_idx += 1;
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
            (k.saturating_mul(2)).max(base_ef / 4)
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
        let ef = self.compute_ada_ef(query, k);
        self.search_impl(query, k, ef)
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
        self.search_impl(query, k, ef_search)
    }

    /// HNSW 底层搜索实现（HNSW1: 消除 search/search_with_ef 重复）
    ///
    /// 多层贪心下降 + 底层 beam search，返回 top-K 结果。
    fn search_impl(&self, query: &[f32], k: usize, ef: usize) -> Vec<(VectorId, f32)> {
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
        // CR-2026-09-06-OrphanResurrection：断链测试接回实验（hnsw_search_tests::
        // search_filtered_empty_index）撞出空索引除零——sample_size=0 时
        // live_count/sample_size 除零 panic。空索引无候选可搜，提前返回。
        if self.nodes.is_empty() || sample_size == 0 {
            return vec![];
        }
        // BATCH16-🔴-1: 审计报告指出采样无跨步，偏向靠前节点。
        // 经源码核验：确实使用 .take(sample_size)，而 compute_ada_ef（同文件 L43-60）
        // 已使用 stride = live_count / sample_size 跨步采样。此处修复为一致。
        let live_count = self.id_map.len();
        let stride = (live_count / sample_size).max(1);
        let mut live_idx = 0usize;
        let mut matched = 0usize;
        for node_opt in &self.nodes {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            if live_idx.is_multiple_of(stride) && matched < sample_size && filter(node.id) {
                matched += 1;
            }
            live_idx += 1;
        }
        let selectivity = if sample_size > 0 {
            matched as f32 / sample_size as f32
        } else {
            1.0
        };

        // 智能路由（§22 解剖结论 / §22.6 第一杠杆）：
        // - 中低选择率(≤30%)：走 PG 同语义 post-filter（ANN 过采样 + 内存裁剪），避免
        //   DABS 全图遍历（10% 选择性下遍历 99.9%–100% 整图，release ~3.3ms）；
        //   post-filter release ~151µs（debug ~0.25ms），详见
        //   docs/benchmarks/knn-postfilter-candidate-read-2026.md §22。
        // - 高选择率(>30%)：走 overfetch（搜索中实时剪枝）。
        if selectivity <= 0.3 {
            self.search_filtered_postfilter(query, k, filter, selectivity)
        } else {
            self.search_filtered_overfetch(query, k, filter)
        }
    }

    /// Post-filter 过滤搜索（PG 同语义，§22 解剖推荐路径）
    ///
    /// 先以「过采样」做纯 ANN 搜索拿到 n = k × expansion 个候选，再在内存侧按过滤谓词
    /// 裁剪并取 top-K。expansion 随选择性倒数放大（选择性越低需过采样越多），并 clamp 到
    /// [4, 50] 防止极端低选择性退化成全扫。
    ///
    /// 与 `search_dabs_filtered`（图内逐节点过滤、低选择性遍历整图）相比：10% 选择性下
    /// 延迟从 release ~3.3ms 降到 ~151µs（debug ~0.25ms），代价是召回从 1.000 降到
    /// ~0.80–0.85（仍高于 PG relaxed 0.577）。
    fn search_filtered_postfilter<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
        selectivity: f32,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let sel = selectivity.max(0.02);
        let expansion = ((1.0 / sel).ceil() as usize).clamp(4, 50);
        let n = k * expansion;
        // 过采样 + Ada-ef 共同决定 beam 宽度；ef 至少覆盖 n 个候选，并 clamp 到图规模。
        let ef = (n * 2)
            .max(self.compute_ada_ef(query, k))
            .max(super::effective_ef_search(self.config.ef_search))
            .max(k)
            .min(self.nodes.len().max(k));
        let raw = self.search_with_ef(query, n, ef);
        raw.into_iter()
            .filter(|(id, _)| filter(*id))
            .take(k)
            .collect()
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
            .max(super::effective_ef_search(self.config.ef_search))
            .max(k);
        let mut candidates = self.search_layer(query, curr_ep, ef, 0);
        // BATCH16-🟡-7 排除备注：实际使用 `for _ in 0..2` 固定 2 次迭代，非 while 循环。
        // 配合 `ef >= self.nodes.len().max(k)` 终止条件，循环有界且安全。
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
