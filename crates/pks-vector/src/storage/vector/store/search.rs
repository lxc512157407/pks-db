//! 向量搜索操作（核心） — F6: 扩展方法已拆到 search_extra.rs
use super::super::distance::DistanceMetric;
use super::SearchResult;
use super::core::VectorStore;
use super::search_helpers::query_features_fingerprint;

impl VectorStore {
    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // BATCH14-🟠-4 修复：校验 query 维度。
        // 原实现无校验，.zip 静默截断不同维度 → 错误距离 → 错误结果。
        if query.len() != self.dim() {
            tracing::warn!(
                query_dim = query.len(),
                store_dim = self.dim(),
                "query vector dimension mismatch with index, returning empty result"
            );
            return Vec::new();
        }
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
                    "H40: Bloom Filter predicted negative, but the learned filter has false-negative risk; continuing the search"
                );
            }
        }

        // A20: 先查语义缓存，命中则直接返回（BATCH-116：缓存键含 k）
        if let Some(cached) = self.semantic_cache_optimizer.lookup(query, k) {
            tracing::debug!(results = cached.len(), "A20: semantic cache hit");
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
                    "A34: vector watermark integrity verification"
                );
            }
        }

        // A20: 将搜索结果写入语义缓存供后续复用（BATCH-116：写入时带 k）
        let cached_results: Vec<(u64, f32)> = raw_results.to_vec();
        self.semantic_cache_optimizer.insert(query, k, cached_results);
        raw_results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 精简搜索（桥接热路径专用）：跳过 `search()` 的全部自适应簿记——
    /// 语义缓存 lookup/insert（含 `raw_results.to_vec()` 整份克隆）、`compute_search_params`
    /// （self_learning/GPTuner 参数推荐 + 多次统计聚合）、`post_search_feedback`
    /// （self_learning 反馈 / GPTuner 反馈 / ADWIN 漂移检测 / 多次 `Vec` 分配）、bloom 过滤——
    /// 直连 `router.search_lean` 核心遍历。
    ///
    /// 适用：SQL KNN 桥接等「每次查询相互独立、无需逐查询自适应」的高频场景。对这类场景，
    /// 上述每查询反馈环既不会被命中（查询不重复）也无收益（学习态对独立查询无效），纯属开销。
    /// 召回由 HNSW 自身 ef（Ada-ef 默认）决定，与 `search()` 同口径。
    pub fn search_lean(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if query.len() != self.dim() {
            return Vec::new();
        }
        let raw = self.router.search_lean(query, k);
        raw.into_iter()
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
        if let Some(r) = self.search_pdx_path(query, k, ef_search) {
            return r;
        }
        if let Some(r) = self.search_turbo_quant_path(query, k, ef_search, batch_factor) {
            return r;
        }
        self.router.search_with_ef(query, k, ef_search)
    }

    /// 🟠-18.57: PDX 快路径（仅 L2）。PDX 结果 <k 时 fallback HNSW 保证 top-k 契约。
    /// 返回 `None` 表示不走 PDX（空 / 非 L2 / 无结果），由调用方继续尝试其他路径。
    fn search_pdx_path(
        &mut self,
        query: &[f32],
        k: usize,
        ef_search: Option<usize>,
    ) -> Option<Vec<(u64, f32)>> {
        let pdx = self.pdx_store.as_ref()?;
        if pdx.is_empty() || self.config().metric != DistanceMetric::L2 {
            return None;
        }
        let pdx_results = pdx.search(query, k);
        if pdx_results.is_empty() {
            return None;
        }
        let mut results: Vec<(u64, f32)> = pdx_results
            .into_iter()
            .map(|r| (r.id, r.distance))
            .collect();
        if results.len() < k {
            let fallback = self
                .router
                .search_with_ef(query, k, ef_search.max(Some(k * 2)));
            fill_results_to_k(&mut results, fallback, k);
        }
        results.truncate(k);
        Some(results)
    }

    /// 🔴-18.54: turbo_quant 快路径（仅 L2）。量化候选与 HNSW 取交集；交集 <k 时
    /// fallback HNSW 保证 top-k 契约。返回 `None` 表示不走该路径。
    fn search_turbo_quant_path(
        &mut self,
        query: &[f32],
        k: usize,
        ef_search: Option<usize>,
        batch_factor: usize,
    ) -> Option<Vec<(u64, f32)>> {
        if self.quant_codes.is_empty() {
            return None;
        }
        let tq = self.turbo_quantizer.as_ref()?;
        if self.config().metric != DistanceMetric::L2 {
            return None;
        }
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
        let mut results: Vec<(u64, f32)> = candidates
            .into_iter()
            .filter(|(id, _)| candidate_ids.contains(id))
            .take(k)
            .collect();
        if results.len() < k {
            let fallback = self
                .router
                .search_with_ef(query, k, ef_search.max(Some(k * 2)));
            fill_results_to_k_excluding(&mut results, fallback, &candidate_ids, k);
        }
        results.truncate(k);
        Some(results)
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
        self.update_query_region_qf(query, k, result_count);
        let estimated_recall = self.estimate_recall(result_count, k, ef_search);
        let actual_strategy = match self.engine_type() {
            crate::vector::engine_router::EngineType::Hnsw => "hnsw",
            crate::vector::engine_router::EngineType::IvfPq => "ivf_pq_search",
        };
        self.self_learning
            .feedback_query(crate::vector::self_learning::QueryOutcome {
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
        self.check_adwin_drift();
        self.update_recent_query_features(query, k, latency_us, result_count, estimated_recall);
        self.log_self_learning_diagnosis();
    }

    fn update_query_region_qf(&mut self, query: &[f32], k: usize, result_count: usize) {
        if result_count > 0 {
            let dim = query.len();
            let features: Vec<f32> = vec![
                k as f32,
                dim as f32,
                query.iter().sum::<f32>() / dim.max(1) as f32,
                query.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            self.query_region_qf
                .insert(&query_features_fingerprint(&features));
        }
    }

    fn estimate_recall(&self, result_count: usize, k: usize, ef_search: Option<usize>) -> f32 {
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
            _ => 1.0,
        };
        completeness * (0.5 + 0.5 * confidence)
    }

    fn check_adwin_drift(&self) {
        if self.self_learning.adwin_drift_stats().0 > 0 {
            let (drift_count, window_mean) = self.adwin_drift_stats();
            if drift_count > 0 {
                tracing::warn!(
                    drift_count,
                    window_mean,
                    "W10: ADWIN drift detected in query feedback"
                );
            }
        }
    }

    fn update_recent_query_features(
        &mut self,
        query: &[f32],
        k: usize,
        latency_us: u64,
        result_count: usize,
        estimated_recall: f32,
    ) {
        let dim = query.len();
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

    fn log_self_learning_diagnosis(&mut self) {
        if self.total_search_count.is_multiple_of(100) && self.total_search_count > 0 {
            let diagnosis = self.diagnose_self_learning();
            tracing::debug!(diagnosis = %diagnosis, "W10: self-learning engine diagnostics");
        }
    }

    pub fn search_with_feedback(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.search(query, k)
    }
}

/// 用 fallback 结果填充 `results` 至 `k` 条（去重：跳过已存在的 id）。
fn fill_results_to_k(results: &mut Vec<(u64, f32)>, fallback: Vec<(u64, f32)>, k: usize) {
    let seen: std::collections::HashSet<u64> = results.iter().map(|(id, _)| *id).collect();
    for (id, dist) in fallback {
        if !seen.contains(&id) {
            results.push((id, dist));
            if results.len() >= k {
                break;
            }
        }
    }
}

/// 与 [`fill_results_to_k`] 同义，但去重集合由调用方提供（turbo_quant 已算出的候选集）。
fn fill_results_to_k_excluding(
    results: &mut Vec<(u64, f32)>,
    fallback: Vec<(u64, f32)>,
    exclude: &std::collections::HashSet<u64>,
    k: usize,
) {
    for (id, dist) in fallback {
        if !exclude.contains(&id) {
            results.push((id, dist));
            if results.len() >= k {
                break;
            }
        }
    }
}

#[cfg(test)]
mod search_smoke_tests {
    use super::*;
    use crate::storage::vector::VectorId;

    fn store(dim: usize) -> VectorStore {
        VectorStore::new(dim)
    }

    #[test]
    fn search_dimension_mismatch_returns_empty() {
        // BATCH14-🟠-4 回归锚：维度不匹配返回空而非错误距离
        let mut s = store(8);
        s.insert(VectorId::from(1u64), vec![0.1; 8], None);
        let hits = s.search(&[0.1; 16], 10); // 16 维查询查 8 维库
        assert!(hits.is_empty(), "维度不匹配应返回空：{hits:?}");
    }

    #[test]
    fn search_finds_inserted_vector_first() {
        let mut s = store(4);
        s.insert(VectorId::from(1u64), vec![1.0, 0.0, 0.0, 0.0], None);
        s.insert(VectorId::from(2u64), vec![0.0, 1.0, 0.0, 0.0], None);
        let hits = s.search(&[1.0, 0.0, 0.0, 0.0], 2);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, VectorId::from(1u64), "最近邻排第一");
        // Cosine 度量下 score = 距离（越小越近），结果按距离升序
        assert!(hits[0].score <= hits[1].score, "距离升序");
    }

    #[test]
    fn search_empty_store_returns_empty() {
        let mut s = store(4);
        assert!(s.search(&[1.0, 0.0, 0.0, 0.0], 10).is_empty());
    }

    #[test]
    fn search_k_truncates_results() {
        let mut s = store(4);
        for i in 0..5u64 {
            s.insert(VectorId::from(i), vec![i as f32; 4], None);
        }
        let hits = s.search(&[2.0, 2.0, 2.0, 2.0], 3);
        assert_eq!(hits.len(), 3, "k=3 截断：{}", hits.len());
    }

    #[test]
    fn remove_then_search_misses_deleted() {
        let mut s = store(4);
        s.insert(VectorId::from(1u64), vec![1.0, 0.0, 0.0, 0.0], None);
        s.remove(VectorId::from(1u64));
        assert!(s.search(&[1.0, 0.0, 0.0, 0.0], 10).is_empty(), "删除后不可检索");
    }

    #[test]
    fn insert_with_meta_stored() {
        // meta 路径：带元数据插入不破坏检索
        let mut s = store(4);
        assert!(s.insert(VectorId::from(7u64), vec![0.5; 4], Some("{\"tag\":\"x\"}".into())));
        let hits = s.search(&[0.5, 0.5, 0.5, 0.5], 5);
        assert_eq!(hits.first().map(|r| r.id), Some(VectorId::from(7u64)));
    }
}
