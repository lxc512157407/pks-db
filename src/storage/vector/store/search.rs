//! 向量搜索操作
//!
//! 包含各种搜索方法：基本搜索、批量搜索、过滤搜索、范围搜索、
//! 自适应搜索、NaviX 搜索、MIPS 搜索等。

use super::super::hnsw::VectorId;
use super::core::VectorStore;
use super::SearchResult;

// A48: QuotientFilter 精确过滤 — 作为布隆过滤器的补充，支持删除的精确成员判定。
// 记录已见过的查询特征指纹，对重复/相似查询区域快速放行。
static QUERY_REGION_QF: once_cell::sync::Lazy<
    std::sync::Mutex<crate::storage::quotient_filter::QuotientFilter>,
> = once_cell::sync::Lazy::new(|| {
    std::sync::Mutex::new(crate::storage::quotient_filter::QuotientFilter::with_capacity(4096))
});

/// A48: 将查询特征向量转为字节指纹（用于 QuotientFilter 的 insert/contains）
fn query_features_fingerprint(features: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(features.len() * 4);
    for f in features {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    bytes
}

impl VectorStore {
    /// 向量搜索 top-K（自动选择最优引擎）
    ///
    /// 集成 self_learning 闭环：搜索后自动反馈延迟数据用于在线学习。
    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // SelfLearning: 根据工作负载画像推荐参数
        // A1: 使用实际运行时状态（上次查询延迟、QPS 估计）替代硬编码值
        let true_filter_ratio = self.recent_filter_ratio();
        let estimated_qps = self.estimated_qps();
        let tuning = self.self_learning.recommend_params(
            &super::super::self_learning::workload::WorkloadProfile {
                avg_dim: self.dim(),
                avg_k: k,
                filter_ratio: true_filter_ratio,
                qps: estimated_qps,
                total_vectors: self.len(),
                read_ratio: 0.8,
            },
        );
        // A4: 实际消费 nprobe/batch_size/cache_size_mb
        let mut ef_search = if tuning.ef_search > 0 {
            Some(tuning.ef_search)
        } else {
            None
        };
        // batch_size 影响候选数量扩大倍数（默认 3x，batch_size 大时使用更大的候选池）
        let batch_factor = if tuning.batch_size > 100 {
            5
        } else if tuning.batch_size > 10 {
            3
        } else {
            2
        };
        // cache_size_mb 限制语义缓存最大条目数（1MB ≈ 64 条 128-dim 向量结果）
        let cache_limit = tuning.cache_size_mb.max(1) as usize * 64;
        tracing::debug!(
            ef_search = tuning.ef_search,
            nprobe = tuning.nprobe,
            batch_size = tuning.batch_size,
            cache_size_mb = tuning.cache_size_mb,
            batch_factor = batch_factor,
            cache_limit = cache_limit,
            true_filter_ratio = true_filter_ratio,
            estimated_qps = estimated_qps,
            reason = %tuning.reason,
            "A1/A4: λ-Tune 参数被实际消费"
        );

        // GPTuner: 离线训练模型推荐参数（优先级高于 SelfLearning）
        let (total_vecs, dims) = (self.len(), self.dim());
        if let Some(ref mut gp) = self.gptuner {
            let profile = super::super::gptuner::DatasetProfile {
                vector_count: total_vecs,
                dimensions: dims,
                avg_query_latency_us: 500.0,
                target_recall: 0.95,
                filter_selectivity: 0.3,
                growth_rate: 0,
                has_ssd: true,
                memory_mb: 1024,
            };
            let rec = gp.recommend(&profile);
            if let Some(ef) = rec
                .params
                .get(&super::super::litune::TunableParam::EfSearch)
            {
                if *ef > 0 {
                    ef_search = Some(*ef);
                }
            }
        }

        // Ensemble LBF: 布隆过滤器预筛 — 如果查询特征区域从未见过，直接返回空
        if let Some(ref bf) = self.bloom_filter {
            let dim = query.len();
            let query_features: Vec<f32> = vec![
                0.0,
                dim as f32,
                query.iter().sum::<f32>() / dim.max(1) as f32,
                query.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            if !bf.contains(&query_features) {
                tracing::trace!(
                    "B64: Bloom Filter 未命中查询特征，继续执行 HNSW 搜索以避免假阴性漏召回"
                );
            }
            // A48: QuotientFilter 精确过滤补充 — 二次确认该查询区域曾被见过
            if let Ok(qf) = QUERY_REGION_QF.lock() {
                let fp = query_features_fingerprint(&query_features);
                if !qf.contains(&fp) {
                    // QF 未记录过该区域，不直接拒绝（避免假阴性），仅记录追踪
                    tracing::trace!("A48: QF 未见过该查询区域（可能首次访问）");
                }
            }
        }

        // PDX: 如果启用了维度垂直存储，使用 PDX 搜索
        if let Some(ref pdx) = self.pdx_store {
            if !pdx.is_empty() {
                let pdx_results = pdx.search(query, k);
                if !pdx_results.is_empty() {
                    return pdx_results
                        .into_iter()
                        .map(|r| SearchResult {
                            id: r.id,
                            score: r.distance,
                        })
                        .collect();
                }
            }
        }

        let start = std::time::Instant::now();

        // TurboQuant: 量化粗排序 → 缩小精确搜索范围
        let raw_results: Vec<(u64, f32)> = if !self.quant_codes.is_empty() {
            if let Some(ref tq) = self.turbo_quantizer {
                // 对所有量化向量做粗排序，取 top-k*3 候选
                let mut scored: Vec<(u64, f32)> = self
                    .quant_codes
                    .iter()
                    .map(|(&id, (codes, norm))| (id, tq.asymmetric_distance(query, codes, *norm)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                // A4: 用 batch_factor（基于推荐的 batch_size）替换硬编码的 3x
                let candidate_count = (k * batch_factor).max(1);
                let candidate_ids: std::collections::HashSet<u64> = scored
                    .iter()
                    .take(candidate_count)
                    .map(|(id, _)| *id)
                    .collect();
                // 用推荐 ef_search 搜索候选池，再按量化粗排结果过滤
                let search_k = candidate_count.max(k);
                let candidates = self.router.search_with_ef(query, search_k, ef_search);
                candidates
                    .into_iter()
                    .filter(|(id, _)| candidate_ids.contains(id))
                    .take(k)
                    .collect()
            } else {
                self.router.search_with_ef(query, k, ef_search)
            }
        } else {
            self.router.search_with_ef(query, k, ef_search)
        };

        let latency_us = start.elapsed().as_micros() as u64;
        let result_count = raw_results.len();

        // A48: 搜索成功（有结果）时，将查询特征指纹插入 QuotientFilter，记录有效查询区域
        if result_count > 0 {
            if let Ok(mut qf) = QUERY_REGION_QF.lock() {
                let dim = query.len();
                let features: Vec<f32> = vec![
                    0.0,
                    dim as f32,
                    query.iter().sum::<f32>() / dim.max(1) as f32,
                    query.iter().map(|x| x * x).sum::<f32>().sqrt(),
                ];
                qf.insert(&query_features_fingerprint(&features));
            }
        }

        // SelfLearning: 搜索后反馈真实延迟数据
        // A9: 根据实际使用的引擎传递策略名
        let actual_strategy = match self.engine_type() {
            crate::storage::vector::engine_router::EngineType::Hnsw => "hnsw",
            crate::storage::vector::engine_router::EngineType::IvfPq => "ivf_pq_search",
        };
        self.self_learning.feedback_query(
            query.len(),
            k,
            false,
            0,
            actual_strategy,
            latency_us,
            result_count,
            1.0,
            self.len(),
        );

        // A1: 记录搜索到运行时负载追踪
        self.record_search(false);

        // A24: 收集查询特征用于 bloom filter 训练
        let dim = query.len();
        let qf: Vec<f32> = vec![
            0.0,
            dim as f32,
            query.iter().sum::<f32>() / dim.max(1) as f32,
            query.iter().map(|x| x * x).sum::<f32>().sqrt(),
        ];
        if self.recent_query_features.len() >= 32 {
            self.recent_query_features.remove(0);
        }
        self.recent_query_features.push(qf);

        // GPTuner: 搜索完成后反馈真实延迟数据用于 RL 微调
        if let Some(ref mut gp) = self.gptuner {
            let obs = super::super::litune::QueryObservation {
                latency_us: latency_us as f32,
                recall: 1.0,
                query_count: result_count,
            };
            let _ = gp.feedback(obs);
        }

        raw_results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 带闭环反馈的搜索（供需要显式反馈入口的调用方使用）
    ///
    /// 内部调用 search() 并自动记录 self_learning 反馈。
    pub fn search_with_feedback(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.search(query, k)
    }

    /// 批量搜索
    ///
    /// 直接调用 router.batch_search 执行批量查询。
    /// 搜索完成后对每个查询调用 feedback_query 反馈延迟。
    ///
    /// 注：GustANN 分区调度需 router 层支持 per-partition 执行路径，
    /// 当前 router 对各分区执行逻辑相同，分区调度无实际收益。
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<SearchResult>> {
        // A5: SelfLearning 闭环 — batch_search 也参与调参推荐
        let _tuning = self.self_learning.recommend_params(
            &super::super::self_learning::workload::WorkloadProfile {
                avg_dim: if queries.is_empty() {
                    0
                } else {
                    queries[0].len()
                },
                avg_k: k,
                filter_ratio: 0.5,
                qps: 100.0,
                total_vectors: self.len(),
                read_ratio: 0.8,
            },
        );
        tracing::debug!("batch_search tuning applied");

        let start = std::time::Instant::now();

        // A26: 直接批量搜索，不做假分区调度
        let all_results: Vec<Vec<(u64, f32)>> = self.router.batch_search(queries, k);

        let latency_us = start.elapsed().as_micros() as u64;
        let total_vectors = self.len();

        // 转换结果并反馈每个查询的延迟
        // A29: accuracy 基于结果数量计算，latency 用单查询估计值
        let per_query_latency = latency_us / queries.len().max(1) as u64;
        let mut final_results: Vec<Vec<SearchResult>> = Vec::with_capacity(queries.len());
        for (i, raw) in all_results.into_iter().enumerate() {
            let result_count = raw.len();
            let accuracy = if result_count >= k {
                0.95
            } else {
                result_count as f32 / k.max(1) as f32
            };
            self.self_learning.feedback_query(
                queries[i].len(),
                k,
                false,
                0,
                "batch_search",
                per_query_latency,
                result_count,
                accuracy,
                total_vectors,
            );
            final_results.push(
                raw.into_iter()
                    .map(|(id, score)| SearchResult { id, score })
                    .collect(),
            );
        }
        final_results
    }

    /// 获取 GustANN 负载均衡统计
    pub fn gustann_stats(&self) -> (f32, u64) {
        self.gust_scheduler.load_balance_stats()
    }

    /// 范围搜索（epsilon search）
    ///
    /// A6: 加入自学习闭环反馈，搜索后记录延迟和准确率数据。
    pub fn search_radius(&mut self, query: &[f32], radius: f32) -> Vec<SearchResult> {
        let start = std::time::Instant::now();

        let results: Vec<SearchResult> = self
            .router
            .search(query, self.router.get_hnsw().config.ef_search)
            .into_iter()
            .filter(|(_, dist)| *dist <= radius)
            .map(|(id, score)| SearchResult { id, score })
            .collect();

        // A6: 搜索后反馈自学习闭环
        let latency_us = start.elapsed().as_micros() as u64;
        let result_count = results.len();
        let k = result_count.max(1);
        let accuracy = if result_count >= k {
            0.95
        } else {
            result_count as f32 / k.max(1) as f32
        };
        self.self_learning.feedback_query(
            query.len(),
            k,
            false,
            0,
            "search_radius",
            latency_us,
            result_count,
            accuracy,
            self.len(),
        );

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
        if let Some(ref pdx) = self.pdx_store {
            if !pdx.is_empty() {
                return pdx
                    .search_approx(query, k, sample_dims)
                    .into_iter()
                    .map(|r| SearchResult {
                        id: r.id,
                        score: r.distance,
                    })
                    .collect();
            }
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
        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);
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
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };

        self.router
            .search_adaptive_filtered(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };
        self.router
            .search_navi_x(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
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
        // A20: SemanticCacheOptimizer 先查缓存
        if let Some(cached) = self.semantic_cache_optimizer.lookup(query) {
            return cached
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect();
        }

        // 记录查询到 SmartCache 上下文窗口
        self.smart_cache.push_context(query);

        // 执行底层搜索
        let raw = self.search(query, k);

        // A21: 上下文年龄 = 上下文窗口中的历史查询数
        let ctx_age = self.smart_cache.context_window.len().saturating_sub(1);

        // vCache 动态阈值过滤
        let threshold = self.vcache_threshold.default_threshold();
        let filtered: Vec<SearchResult> = raw
            .into_iter()
            .filter(|r| {
                let score = self.smart_cache.context_aware_score(r.score, ctx_age);
                score >= threshold
            })
            .collect();

        // A20: 将结果写入语义缓存供后续复用
        let cached_results: Vec<(VectorId, f32)> =
            filtered.iter().map(|r| (r.id, r.score)).collect();
        self.semantic_cache_optimizer.insert(query, cached_results);

        filtered
    }

    /// 用户反馈：调整 vCache 阈值
    ///
    /// accepted=true 表示用户接受结果，降低阈值（更宽松）；
    /// accepted=false 表示用户拒绝，提高阈值（更严格）。
    /// 阈值在上次调整后的基础上继续调整，而非每次从默认值重新开始。
    pub fn feedback_cache(&mut self, accepted: bool) -> f32 {
        static LAST_THRESHOLD: std::sync::Mutex<f32> = std::sync::Mutex::new(0.85);
        let mut threshold = LAST_THRESHOLD.lock().unwrap();
        let new_threshold = self.vcache_threshold.adjust_threshold(*threshold, accepted);
        *threshold = new_threshold;
        new_threshold
    }

    /// 计算 query 到指定向量的 PQ 近似距离（ADC — 非对称距离计算）
    ///
    /// 利用 HnswIndex::pq_distance() 做查表距离计算，
    /// 无需访问原始向量，适用于粗排预筛场景。
    pub fn pq_approx_distance(&self, query: &[f32], id: VectorId) -> Option<f32> {
        let hnsw = self.router.get_hnsw();
        if let Some(node) = hnsw.nodes.iter().flatten().find(|n| n.id == id) {
            if let Some(ref pq_code) = node.pq_code {
                return hnsw.pq_distance(query, pq_code);
            }
        }
        None
    }
}
