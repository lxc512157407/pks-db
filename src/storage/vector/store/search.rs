//! 向量搜索操作（核心） — F6: 扩展方法已拆到 search_extra.rs
use super::core::VectorStore;
use super::search_helpers::query_features_fingerprint;
use super::SearchResult;

impl VectorStore {
    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // B52: 空 query 提前返回，避免后续 bloom 特征计算除零
        if query.is_empty() || k == 0 {
            return Vec::new();
        }
        // A24: Ensemble Learned Bloom Filter 预筛（ICML 2025）
        // H40: 学习型布隆过滤器存在假阴性风险，不能据此直接返回空结果。
        // 预测为负时仅记录信号，仍继续执行搜索，保证召回率不被误杀。
        if let Some(ref bf) = self.bloom_filter {
            let dim = query.len();
            // B95: 特征计算前过滤 NaN/inf，防止污染语义缓存特征空间
            let sum: f32 = query.iter().sum();
            let sq_sum: f32 = query.iter().map(|x| x * x).sum();
            // 若查询向量含 NaN/inf，跳过 Bloom Filter 预筛（降级为全扫描）
            if sum.is_finite() && sq_sum.is_finite() {
                let query_features: Vec<f32> = vec![
                    k as f32,
                    dim as f32,
                    // B52: dim.max(1) 防御除零（与 L198 保持一致）
                    sum / dim.max(1) as f32,
                    (sq_sum / dim.max(1) as f32).sqrt(),
                ];
                if !bf.contains(&query_features) {
                    tracing::debug!(
                        "H40: Bloom Filter 预测查询为负，但学习型过滤器存在假阴性风险，继续执行搜索"
                    );
                }
            } else {
                tracing::warn!("B95: 查询向量含 NaN/inf，跳过 Bloom Filter 预筛");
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
        self.post_search_feedback(query, k, &raw_results, latency_us);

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

    pub(super) fn compute_search_params(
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
            {
                if *ef > 0 {
                    ef_search = Some(*ef);
                }
            }
        }
        (ef_search, batch_factor, nprobe, cache_limit)
    }

    pub(super) fn execute_search(
        &mut self,
        query: &[f32],
        k: usize,
        ef_search: Option<usize>,
        batch_factor: usize,
        nprobe: Option<usize>,
    ) -> Vec<(u64, f32)> {
        // A4: nprobe override for IVF-PQ search (no longer just logging)
        if let Some(np) = nprobe {
            if np > 0 {
                self.router.set_runtime_nprobe(np);
            }
        }
        if let Some(ref pdx) = self.pdx_store {
            if !pdx.is_empty() {
                let pdx_results = pdx.search(query, k);
                if !pdx_results.is_empty() {
                    return pdx_results
                        .into_iter()
                        .map(|r| (r.id, r.distance))
                        .collect();
                }
            }
        }
        if !self.quant_codes.is_empty() {
            if let Some(ref tq) = self.turbo_quantizer {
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
                let candidates =
                    self.router
                        .search_with_ef(query, candidate_count.max(k), ef_search);
                return candidates
                    .into_iter()
                    .filter(|(id, _)| candidate_ids.contains(id))
                    .take(k)
                    .collect();
            }
        }
        self.router.search_with_ef(query, k, ef_search)
    }

    pub(super) fn post_search_feedback(
        &mut self,
        query: &[f32],
        k: usize,
        results: &[(u64, f32)],
        latency_us: u64,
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
        // 由于 HNSW/IVF 引擎未暴露 visited_count/ef_search 实际探索信号，
        // 用 `min(result_count, k) / k` 作为 recall 的下界估计：
        // - 结果不足 k 个 → 召回不完整，recall < 1.0
        // - 结果 >= k 个 → 下界为 1.0（真实 recall 可能更低但此处无法测量）
        // TODO: 引擎层若能返回 visited_count 等信号，可替换为更精确的估算
        let estimated_recall = if k > 0 {
            (result_count.min(k) as f32) / (k as f32)
        } else {
            1.0
        };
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
            estimated_recall,
            self.len(),
        );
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
