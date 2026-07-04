//! 向量搜索操作（核心） — F6: 扩展方法已拆到 search_extra.rs
use super::SearchResult;
use super::core::VectorStore;
use super::search_helpers::query_features_fingerprint;

impl VectorStore {
    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // A24: Ensemble Learned Bloom Filter 预筛（ICML 2025）
        // H40: 学习型布隆过滤器存在假阴性风险，不能据此直接返回空结果。
        // 预测为负时仅记录信号，仍继续执行搜索，保证召回率不被误杀。
        if let Some(ref bf) = self.bloom_filter {
            let dim = query.len();
            let query_features: Vec<f32> = vec![
                0.0,
                dim as f32,
                query.iter().sum::<f32>() / dim as f32,
                (query.iter().map(|x| x * x).sum::<f32>() / dim as f32).sqrt(),
            ];
            if !bf.contains(&query_features) {
                tracing::debug!(
                    "H40: Bloom Filter 预测查询为负，但学习型过滤器存在假阴性风险，继续执行搜索"
                );
            }
        }

        // A20: 先查语义缓存，命中则直接返回
        if let Some(cached) = self.semantic_cache_optimizer.lookup(query) {
            tracing::debug!(results = cached.len(), "A20: 语义缓存命中");
            return cached
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect();
        }
        let (ef_search, batch_factor, nprobe, cache_limit) = self.compute_search_params(query, k);
        // A4: cache_limit drives semantic cache capacity (no longer just logging)
        self.semantic_cache_optimizer.set_max_entries(cache_limit);
        // A15: measure search latency for GPTuner feedback
        let search_start = std::time::Instant::now();
        let raw_results = self.execute_search(query, k, ef_search, batch_factor, nprobe);
        let latency_us = search_start.elapsed().as_micros() as u64;
        self.post_search_feedback(query, k, &raw_results, latency_us, ef_search);

        // A34: 向量水印完整性校验 — 启用水印后验证数据集版权
        if self.watermark.is_some() {
            let wm = self.verify_watermark(super::features::WATERMARK_PAYLOAD);
            if wm.total_bits > 0 {
                tracing::debug!(
                    confidence = wm.confidence,
                    matched = wm.matched_bits,
                    total = wm.total_bits,
                    detected = wm.detected,
                    "A34: 向量水印完整性校验"
                );
            }
        }

        // A20: 将搜索结果写入语义缓存供后续复用
        let cached_results: Vec<(u64, f32)> = raw_results.to_vec();
        self.semantic_cache_optimizer.insert(query, cached_results);
        raw_results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    #[doc(hidden)]
    pub fn compute_search_params(
        &mut self,
        _query: &[f32],
        k: usize,
    ) -> (Option<usize>, usize, Option<usize>, usize) {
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
        let mut ef_search = if tuning.ef_search > 0 {
            Some(tuning.ef_search)
        } else {
            None
        };
        let batch_factor = if tuning.batch_size > 100 {
            5
        } else if tuning.batch_size > 10 {
            3
        } else {
            2
        };
        // A4: extract cache_limit and nprobe for downstream consumption
        let cache_limit = tuning.cache_size_mb.max(1) * 64;
        let nprobe = if tuning.nprobe > 0 {
            Some(tuning.nprobe)
        } else {
            None
        };
        let (vc, d) = (self.len(), self.dim());
        let filt_ratio = self.recent_filter_ratio();
        let mem_mb = self.estimated_memory_mb() as usize;
        let avg_lat = self.avg_query_latency_us();
        let growth_rate = self.estimated_growth_rate();
        if let Some(ref mut gp) = self.gptuner {
            let rec = gp.recommend(&super::super::gptuner::DatasetProfile {
                vector_count: vc,
                dimensions: d,
                avg_query_latency_us: avg_lat,
                target_recall: 0.95,
                filter_selectivity: filt_ratio,
                growth_rate,
                has_ssd: true,
                memory_mb: mem_mb,
            });
            if let Some(ef) = rec
                .params
                .get(&super::super::litune::TunableParam::EfSearch)
                && *ef > 0
            {
                ef_search = Some(*ef);
            }
        }
        (ef_search, batch_factor, nprobe, cache_limit)
    }

    #[doc(hidden)]
    pub fn execute_search(
        &mut self,
        query: &[f32],
        k: usize,
        ef_search: Option<usize>,
        batch_factor: usize,
        nprobe: Option<usize>,
    ) -> Vec<(u64, f32)> {
        // A4: nprobe override for IVF-PQ search (no longer just logging)
        if let Some(np) = nprobe
            && np > 0
        {
            self.router.set_runtime_nprobe(np);
        }
        if let Some(ref pdx) = self.pdx_store
            && !pdx.is_empty()
        {
            let pdx_results = pdx.search(query, k);
            if !pdx_results.is_empty() {
                return pdx_results
                    .into_iter()
                    .map(|r| (r.id, r.distance))
                    .collect();
            }
        }
        if !self.quant_codes.is_empty()
            && let Some(ref tq) = self.turbo_quantizer
        {
            let mut scored: Vec<(u64, f32)> = self
                .quant_codes
                .iter()
                .map(|(&id, (codes, norm))| (id, tq.asymmetric_distance(query, codes, *norm)))
                .collect();
            scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let candidate_count = (k * batch_factor).max(1);
            let candidate_ids: std::collections::HashSet<u64> = scored
                .iter()
                .take(candidate_count)
                .map(|(id, _)| *id)
                .collect();
            let candidates = self
                .router
                .search_with_ef(query, candidate_count.max(k), ef_search);
            return candidates
                .into_iter()
                .filter(|(id, _)| candidate_ids.contains(id))
                .take(k)
                .collect();
        }
        self.router.search_with_ef(query, k, ef_search)
    }

    #[doc(hidden)]
    pub fn post_search_feedback(
        &mut self,
        query: &[f32],
        k: usize,
        results: &[(u64, f32)],
        latency_us: u64,
        ef_search: Option<usize>,
    ) {
        let result_count = results.len();
        if result_count > 0 {
            // M41 修复：使用实例字段替代全局 static
            let dim = query.len();
            // M42 修复：第一个特征使用 k（搜索的 top_k）而非硬编码 0.0，
            // 使查询指纹能区分不同 k 值的查询
            let features: Vec<f32> = vec![
                k as f32,
                dim as f32,
                query.iter().sum::<f32>() / dim.max(1) as f32,
                query.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            self.query_region_qf
                .insert(&query_features_fingerprint(&features));
        }
        // A-50/A-53 修复：估算 recall 下界，替代原先硬编码的 1.0。
        // 估算策略（双信号融合）：
        // 1. result_count 信号：结果不足 k 个 → 召回不完整，recall < 1.0
        // 2. ef_search 信号：ef_search 是 HNSW 搜索预算（探索的候选节点数上界），
        //    k/ef_search 比例反映搜索预算充裕度——ef 远大于 k 时召回更可靠。
        // 双信号融合公式：
        //   recall ≈ completeness × confidence
        //   completeness = min(result_count, k) / k   （结果完整性）
        //   confidence = 1 - exp(-(ef/k - 1))          （预算充裕度，ef=k 时 confidence≈0）
        //   最终 recall = completeness × (0.5 + 0.5 × confidence)
        //                ↑ 保底 50% 置信（避免 ef=k 时 recall 归零）
        // 当 ef_search 不可用（None）时回退到纯 completeness 估算。
        let completeness = if k > 0 {
            (result_count.min(k) as f32) / (k as f32)
        } else {
            1.0
        };
        let confidence = match ef_search {
            Some(ef) if ef > 0 && k > 0 => {
                let ratio = ef as f32 / k as f32;
                1.0 - (-((ratio - 1.0).max(0.0))).exp()
            }
            _ => 1.0, // 无 ef 信号时 confidence 默认 1.0（回退到原行为）
        };
        let estimated_recall = completeness * (0.5 + 0.5 * confidence);
        let actual_strategy = match self.engine_type() {
            crate::storage::vector::engine_router::EngineType::Hnsw => "hnsw",
            crate::storage::vector::engine_router::EngineType::IvfPq => "ivf_pq_search",
        };
        self.self_learning
            .feedback_query(crate::storage::vector::self_learning::QueryOutcome {
                dim: query.len(),
                k,
                has_filter: false,
                filter_count: 0,
                strategy: actual_strategy,
                latency_us,
                result_count,
                accuracy: estimated_recall,
                total_vectors: self.len(),
            });
        self.record_search(false);
        let dim = query.len();
        // M42 修复（2026-06-18）：第二处特征向量 qf_feat 也使用 k（top_k）作为
        // 第一个元素，与 QUERY_REGION_QF 的 features 保持一致。
        // 否则进入 recent_query_features 的样本永远携带 0.0，
        // 训练 bloom_oracles 时无法区分不同 k 值的查询。
        let qf_feat: Vec<f32> = vec![
            k as f32,
            dim as f32,
            query.iter().sum::<f32>() / dim.max(1) as f32,
            query.iter().map(|x| x * x).sum::<f32>().sqrt(),
        ];
        if self.recent_query_features.len() >= 32 {
            self.recent_query_features.pop_front();
        }
        self.recent_query_features.push_back(qf_feat);
        self.record_query_latency(latency_us);
        if let Some(ref mut gp) = self.gptuner {
            let _ = gp.feedback(super::super::litune::QueryObservation {
                latency_us: latency_us as f32,
                recall: estimated_recall,
                query_count: result_count,
            });
        }
    }

    pub fn search_with_feedback(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.search(query, k)
    }
}
