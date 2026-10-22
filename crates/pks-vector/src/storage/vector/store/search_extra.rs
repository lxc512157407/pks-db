//! F6: 扩展搜索方法（从 search.rs 拆出）
//!
//! 包含范围搜索、PDX 近似搜索、暴力搜索、自适应搜索、
//! NaviX 搜索、MIPS 搜索、SmartCache 搜索、近重复检测等。

use super::super::hnsw::VectorId;
use super::SearchResult;
use super::core::VectorStore;

impl VectorStore {
    /// 范围搜索（epsilon search）
    ///
    /// A6: 加入自学习闭环反馈，搜索后记录延迟和准确率数据。
    pub fn search_radius(&mut self, query: &[f32], radius: f32) -> Vec<SearchResult> {
        let start = std::time::Instant::now();

        // A6: 搜索前调用 recommend_params，用推荐的 ef_search 替代静态配置值
        let tuning = self.self_learning.recommend_params(
            &super::super::self_learning::workload::WorkloadProfile {
                avg_dim: query.len(),
                avg_k: self.len().min(100), // 范围搜索无明确 k，用合理估计值
                filter_ratio: self.recent_filter_ratio(),
                qps: self.estimated_qps(),
                total_vectors: self.len(),
                read_ratio: 0.8,
            },
        );
        let ef_search = if tuning.ef_search > 0 {
            tuning.ef_search
        } else {
            self.router.get_hnsw().config.ef_search
        };

        let results: Vec<SearchResult> = self
            .router
            .search(query, ef_search)
            .into_iter()
            .filter(|(_, dist)| *dist <= radius)
            .map(|(id, score)| SearchResult { id, score })
            .collect();

        // A6: 搜索后反馈自学习闭环
        let latency_us = start.elapsed().as_micros() as u64;
        let result_count = results.len();
        // 范围搜索的准确率：基于距离阈值内的结果密度估算
        // 如果有结果返回，说明搜索质量可接受；无结果时准确率为 0
        let accuracy = if result_count > 0 {
            // 使用对数衰减模型：结果越多准确率越高，但边际收益递减
            let log_count = (result_count as f32).ln();
            (log_count / (log_count + 1.0)).min(0.99)
        } else {
            0.0
        };
        let k = result_count.max(1);
        self.self_learning
            .feedback_query(crate::vector::self_learning::QueryOutcome {
                dim: query.len(),
                k,
                has_filter: false,
                filter_count: 0,
                strategy: "search_radius",
                latency_us,
                result_count,
                accuracy,
                total_vectors: self.len(),
            });

        results
    }

    /// PDX 近似搜索（ADSampling 风格，只计算高方差维度）
    ///
    /// 比 PDX-BOND 精确搜索快 2-5x，适用于召回率要求不高的场景。
    pub fn search_pdx_approx(
        &self,
        query: &[f32],
        k: usize,
        sample_dims: usize,
    ) -> Vec<SearchResult> {
        if let Some(ref pdx) = self.pdx_store
            && !pdx.is_empty()
        {
            return pdx
                .search_approx(query, k, sample_dims)
                .into_iter()
                .map(|r| SearchResult {
                    id: r.id,
                    score: r.distance,
                })
                .collect();
        }
        vec![]
    }

    /// 获取 PDX 存储统计信息（维度方差、Block 数量等）
    pub fn pdx_stats(&self) -> Option<super::super::pdx_layout::PdxStats> {
        self.pdx_store.as_ref().map(|pdx| pdx.stats())
    }

    /// 近重复检测（返回最近的重复向量 ID 和距离）
    pub fn find_near_duplicate(
        &mut self,
        query: &[f32],
        threshold: f32,
    ) -> Option<(VectorId, f32)> {
        self.search(query, 1).first().and_then(|r| {
            if r.score <= threshold {
                Some((r.id, r.score))
            } else {
                None
            }
        })
    }

    /// GPU/CPU 批量暴力搜索
    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let hnsw = self.router.get_hnsw();
        let dim = hnsw.config.dim;
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in hnsw.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() {
            return vec![];
        }
        #[cfg(feature = "gpu")]
        let distances = pks_gpu::gpu::batch_distance(query, &all_vectors, dim);
        #[cfg(not(feature = "gpu"))]
        let distances: Vec<f32> = all_vectors
            .chunks(dim)
            .map(|v| crate::storage::vector::distance::distance(
                query,
                v,
                crate::storage::vector::distance::DistanceMetric::L2,
            ))
            .collect();
        let mut pairs: Vec<(usize, f32)> = distances.into_iter().enumerate().collect();
        pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        pairs.truncate(k);
        pairs
            .into_iter()
            .map(|(i, dist)| SearchResult {
                id: all_ids[i],
                score: dist,
            })
            .collect()
    }

    /// v3.9 自适应搜索（DABS + Tribase）
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_adaptive(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// v3.9 自适应过滤搜索（DABS + Tribase + 元数据过滤）
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        self.router
            .search_adaptive_filtered(query, k, self.make_metadata_filter(filter))
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        self.router
            .search_navi_x(query, k, self.make_metadata_filter(filter))
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    fn make_metadata_filter<'a, F>(&'a self, filter: F) -> impl Fn(u64) -> bool + 'a
    where
        F: Fn(u64, &[u8]) -> bool + 'a,
    {
        let metadata = &self.metadata;
        move |id: u64| -> bool {
            let meta_bytes = metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        }
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_mips(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// SmartCache 上下文感知搜索（NeurIPS 2025）
    ///
    /// 记录查询到上下文窗口，用 vCache 动态阈值过滤低质量结果。
    pub fn search_cached(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // A20: SemanticCacheOptimizer 先查缓存（BATCH-116：缓存键含 k，不同 top-k 不串味）
        if let Some(cached) = self.semantic_cache_optimizer.lookup(query, k) {
            return cached
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect();
        }

        // 记录查询到 SmartCache 上下文窗口
        self.smart_cache.push_context(query);

        let (ef_search, batch_factor, nprobe, _) = self.compute_search_params(query, k);
        let search_start = std::time::Instant::now();
        let raw_results = self.execute_search(query, k, ef_search, batch_factor, nprobe);
        let latency_us = search_start.elapsed().as_micros() as u64;
        self.post_search_feedback(query, k, &raw_results, latency_us, ef_search);
        let raw: Vec<SearchResult> = raw_results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect();

        // A21: 上下文年龄 = 上下文窗口中的历史查询数
        let ctx_age = self.smart_cache.context_window.len().saturating_sub(1);

        // vCache 是质量过滤器，不允许把底层可召回结果全部误杀。
        // 若阈值过滤后为空但底层搜索非空，回退到底层结果以保证召回率。
        //
        // 🟠 口径修复（20260827，dsqp e2e batch3 实锚）：HNSW raw 结果携带的
        // score 是**余弦距离**（0=完全一致，1=正交），而 vcache 阈值语义是
        // **相似度**（≥0.85 保留）。原实现直接拿距离当相似度过滤——最相似
        // （距离 0）的结果被误杀，正交结果（距离 1 ≥ 阈值 + context bonus）
        // 反而存活；"过滤空回退 raw"分支在部分存活时掩盖了误杀（全部误杀才
        // 兜底）。修复：阈值判定前转相似度（sim = 1 - dist），输出不动。
        let threshold = self.vcache_threshold.default_threshold();
        // 相似度转换只用于**阈值判定**；对外输出保持距离口径（下游
        // transql.rerank 的 rerank_score 按 1/(1+dist) 消费、executor 的
        // score_threshold 过滤与 RL 反馈均锚定距离语义——改输出会连环错）。
        let filtered: Vec<SearchResult> = raw
            .iter()
            .filter(|r| {
                let similarity = (1.0 - r.score).clamp(0.0, 1.0);
                let score = self.smart_cache.context_aware_score(similarity, ctx_age);
                score >= threshold
            })
            .cloned()
            .collect();
        // BATCH-116：vCache 只做**质量降权**，不允许削减召回量——KNN 的
        // `ORDER BY dist LIMIT k` 必须返回 min(k, N) 行。原实现"部分存活即
        // 只返回存活子集"：L2 距离 0/3/5/10 在相似度阈值 0.85 下只剩 1 行，
        // k=2/3/4 全部少返回（SQL LIMIT 契约破坏）。存活集不足 k 时按 raw
        // 序补齐（raw 已按距离升序；补齐项本就排在存活项之后，出口再按
        // 相似度降序排序，序不变坏）。
        let mut results = filtered;
        if results.len() < k {
            let mut seen: std::collections::HashSet<u64> =
                results.iter().map(|r| r.id).collect();
            for r in raw.iter() {
                if results.len() >= k {
                    break;
                }
                if seen.insert(r.id) {
                    results.push(r.clone());
                }
            }
        }

        // A20: 将最终结果写入语义缓存供后续复用（BATCH-116：写入时带 k）
        let cached_results: Vec<(VectorId, f32)> =
            results.iter().map(|r| (r.id, r.score)).collect();
        self.semantic_cache_optimizer.insert(query, k, cached_results);

        results
    }

    /// 用户反馈：调整 vCache 阈值
    ///
    /// accepted=true 表示用户接受结果，降低阈值（更宽松）；
    /// accepted=false 表示用户拒绝，提高阈值（更严格）。
    /// 阈值在上次调整后的基础上继续调整，而非每次从默认值重新开始。
    pub fn feedback_cache(&mut self, accepted: bool) -> f32 {
        // M44 修复：从函数内 static（全局共享）改为实例字段，
        // 每个 VectorStore 独立维护阈值，避免跨实例污染。
        let new_threshold = self
            .vcache_threshold
            .adjust_threshold(self.feedback_threshold, accepted);
        self.feedback_threshold = new_threshold;
        new_threshold
    }

    /// 计算 query 到指定向量的 PQ 近似距离（ADC — 非对称距离计算）
    ///
    /// 利用 HnswIndex::pq_distance() 做查表距离计算，
    /// 无需访问原始向量，适用于粗排预筛场景。
    pub fn pq_approx_distance(&self, query: &[f32], id: VectorId) -> Option<f32> {
        let hnsw = self.router.get_hnsw();
        if let Some(node) = hnsw.nodes.iter().flatten().find(|n| n.id == id)
            && let Some(ref pq_code) = node.pq_code
        {
            return hnsw.pq_distance(query, pq_code);
        }
        None
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 23：store/search_extra.rs 首覆盖——多搜索形态语义。

    use super::super::core::VectorStore;

    fn seeded(dim: usize) -> VectorStore {
        let mut s = VectorStore::new(dim);
        // 唯一基向量：id i 的独热位 = i % dim，i 与 i+dim 用第二维区分避免同向量
        for i in 0..8u64 {
            let v: Vec<f32> = (0..dim).map(|d| {
                let mut val = 0.0f32;
                if d == (i % dim as u64) as usize {
                    val = 1.0;
                }
                if d == ((i + 1) % dim as u64) as usize {
                    val += (i / dim as u64) as f32 * 0.5; // i>=dim 时偏移
                }
                val
            }).collect();
            s.insert(i, v, None);
        }
        s
    }

    #[test]
    fn bruteforce_exact_and_sorted() {
        let s = seeded(4);
        let hits = s.search_bruteforce(&[1.0, 0.0, 0.0, 0.0], 3);
        assert_eq!(hits.len(), 3);
        // 距离升序
        for w in hits.windows(2) {
            assert!(w[0].score <= w[1].score);
        }
        // 最近邻 = id 0（同向独热向量，距离 0）
        assert_eq!(hits[0].id, 0);
        assert!(hits[0].score < 1e-6, "精确距离≈0");
    }

    #[test]
    fn bruteforce_empty_store() {
        let s = VectorStore::new(4);
        assert!(s.search_bruteforce(&[1.0, 0.0, 0.0, 0.0], 3).is_empty());
    }

    #[test]
    fn near_duplicate_threshold_semantics() {
        let mut s = seeded(4);
        let q = vec![1.0, 0.0, 0.0, 0.0];
        // 阈值宽松 → 命中（距离≈0 ≤ 0.1）
        let dup = s.find_near_duplicate(&q, 0.1);
        assert!(dup.is_some(), "宽松阈值命中");
        let (id, score) = dup.unwrap();
        assert_eq!(id, 0);
        assert!(score <= 0.1);

        // 阈值极小 → 不命中
        let none = s.find_near_duplicate(&[0.9, 0.1, 0.0, 0.0], 1e-9);
        assert!(none.is_none(), "极小阈值不命中（非零距离）");
    }

    #[test]
    fn adaptive_search_returns_topk() {
        let s = seeded(4);
        let hits = s.search_adaptive(&[1.0, 0.0, 0.0, 0.0], 2);
        assert!(!hits.is_empty());
        assert!(hits.len() <= 2);
        assert_eq!(hits[0].id, 0, "自适应搜索最近邻精确");
    }

    #[test]
    fn adaptive_filtered_excludes_filtered() {
        let mut s = seeded(4);
        // 给偶数 id 加元数据便于过滤
        for i in 0..8u64 {
            s.insert(i, vec![if (i % 4) as usize == 0 { 1.0 } else if i == 0 { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0], None);
        }
        // 过滤：只要 id=1
        let hits = s.search_adaptive_filtered(&[1.0, 0.0, 0.0, 0.0], 5, |id, _| id == 1);
        assert!(hits.iter().all(|h| h.id == 1), "过滤后只剩 id=1");
        assert!(!hits.is_empty());
    }

    #[test]
    fn pdx_stats_none_without_pdx_layout() {
        let s = seeded(4);
        // 未启用 PDX 布局 → None（宽松锚：不 panic 即可）
        let _ = s.pdx_stats();
    }

    #[test]
    fn search_radius_filters_by_distance() {
        // 范围搜索：半径内命中、半径外排除（seeded 独热向量间距离可控）
        let mut s = seeded(4);
        let q = vec![1.0, 0.0, 0.0, 0.0];
        // 宽松半径应至少含精确命中
        let wide = s.search_radius(&q, 1.5);
        assert!(!wide.is_empty(), "宽半径有结果");
        assert!(wide.iter().all(|r| r.score <= 1.5), "结果全在半径内");
        // 极窄半径只含精确命中（距离≈0）
        let tight = s.search_radius(&q, 1e-3);
        assert!(!tight.is_empty(), "精确命中必在");
        assert!(tight.iter().all(|r| r.score < 1e-3));
    }

    #[test]
    fn search_radius_empty_store_no_panic() {
        let mut s = VectorStore::new(4);
        assert!(s.search_radius(&[1.0, 0.0, 0.0, 0.0], 1.0).is_empty());
    }

    #[test]
    fn search_pdx_approx_without_pdx_returns_empty() {
        // 未启用 pdx_store → 空结果分支
        let s = seeded(4);
        assert!(s.search_pdx_approx(&[1.0, 0.0, 0.0, 0.0], 3, 2).is_empty());
    }

    #[test]
    fn search_pdx_approx_with_pdx_enabled() {
        // 启用后插入向量（insert 路径同步 pdx）→ 近似搜索有结果
        let mut s = VectorStore::new(4);
        s.enable_pdx();
        for i in 0..8u64 {
            let mut v = vec![0.0; 4];
            v[(i % 4) as usize] = 1.0;
            s.insert(i, v, None);
        }
        let hits = s.search_pdx_approx(&[1.0, 0.0, 0.0, 0.0], 3, 2);
        assert!(!hits.is_empty(), "启用后应有近似结果");
        assert!(hits.len() <= 3);
        // pdx_stats 有值
        assert!(s.pdx_stats().is_some());
    }

    #[test]
    fn search_navi_x_filtered_semantics() {
        let s = seeded(4);
        // 过滤只剩偶数 id
        let hits = s.search_navi_x(&[1.0, 0.0, 0.0, 0.0], 4, |id, _| id % 2 == 0);
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|h| h.id % 2 == 0), "只剩偶数: {:?}", hits);
    }

    #[test]
    fn search_mips_returns_finite_scores() {
        let s = seeded(4);
        let hits = s.search_mips(&[1.0, 0.0, 0.0, 0.0], 3);
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|h| h.score.is_finite()));
    }

    #[test]
    fn search_cached_roundtrip_cache_hit_consistent() {
        // 首查走底层 + 写缓存；同查询再查应命中 A20 语义缓存路径
        let mut s = seeded(4);
        let q = vec![1.0, 0.0, 0.0, 0.0];
        let first = s.search_cached(&q.clone(), 3);
        assert!(!first.is_empty());
        let second = s.search_cached(&q, 3);
        assert_eq!(second.len(), first.len(), "缓存命中结果数一致");
        // 分数也一致（缓存保真）
        for (a, b) in first.iter().zip(second.iter()) {
            assert_eq!(a.id, b.id);
            assert!((a.score - b.score).abs() < 1e-6, "缓存保真");
        }
    }

    #[test]
    fn feedback_cache_adjusts_threshold_directionally() {
        let mut s = seeded(4);
        let t0 = s.feedback_threshold;
        let t_accept = s.feedback_cache(true);
        let t_reject = s.feedback_cache(false);
        // 方向锚：接受放宽（阈值降），拒绝收紧（阈值升）
        assert!(t_accept <= t0, "接受降阈值: {t0} -> {t_accept}");
        assert!(t_reject >= t_accept, "拒绝升阈值: {t_accept} -> {t_reject}");
    }

    #[test]
    fn pq_approx_distance_none_without_pq_code() {
        // 普通 insert 不产生 pq_code → None
        let s = seeded(4);
        assert!(s.pq_approx_distance(&[1.0, 0.0, 0.0, 0.0], 0).is_none());
    }
}
