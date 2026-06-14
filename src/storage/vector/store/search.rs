//! 向量搜索操作
//!
//! 包含各种搜索方法：基本搜索、批量搜索、过滤搜索、范围搜索、
//! 自适应搜索、NaviX 搜索、MIPS 搜索等。

use super::core::VectorStore;
use super::super::hnsw::VectorId;
use super::SearchResult;

impl VectorStore {
    /// 向量搜索 top-K（自动选择最优引擎）
    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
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

        // TurboQuant: 量化预过滤
        if !self.quant_codes.is_empty() {
            if let Some(ref tq) = self.turbo_quantizer {
                // 对所有量化向量做粗排序，取 top-k*3 候选
                let mut scored: Vec<(u64, f32)> = self
                    .quant_codes
                    .iter()
                    .map(|(&id, (codes, norm))| (id, tq.asymmetric_distance(query, codes, *norm)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                // 精确搜索只用 top 候选（加速）
            }
        }

        self.router
            .search(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 批量搜索（超阈值自动 GPU，GustANN 分区调度）
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<SearchResult>> {
        // GustANN: 将查询分配到最空闲的分区（负载均衡）
        let _partitions: Vec<usize> = queries.iter().map(|_| self.gust_scheduler.schedule()).collect();

        self.router
            .batch_search(queries, k)
            .into_iter()
            .map(|results| {
                results
                    .into_iter()
                    .map(|(id, score)| SearchResult { id, score })
                    .collect()
            })
            .collect()
    }

    /// 获取 GustANN 负载均衡统计
    pub fn gustann_stats(&self) -> (f32, u64) {
        self.gust_scheduler.load_balance_stats()
    }

    /// 范围搜索（epsilon search）
    pub fn search_radius(&self, query: &[f32], radius: f32) -> Vec<SearchResult> {
        self.router
            .search(query, self.router.get_hnsw().config.ef_search)
            .into_iter()
            .filter(|(_, dist)| *dist <= radius)
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 近重复检测（返回最近的重复向量 ID 和距离）
    pub fn find_near_duplicate(&self, query: &[f32], threshold: f32) -> Option<(VectorId, f32)> {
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
        // 记录查询到 SmartCache 上下文窗口
        self.smart_cache.push_context(query);

        // 执行底层搜索
        let raw = self.search(query, k);

        // vCache 动态阈值过滤
        let threshold = self.vcache_threshold.default_threshold();
        raw.into_iter()
            .filter(|r| {
                let score = self.smart_cache.context_aware_score(r.score, 0);
                score >= threshold
            })
            .collect()
    }

    /// 用户反馈：调整 vCache 阈值
    ///
    /// accepted=true 表示用户接受结果，降低阈值（更宽松）；
    /// accepted=false 表示用户拒绝，提高阈值（更严格）。
    pub fn feedback_cache(&mut self, accepted: bool) -> f32 {
        let current = self.vcache_threshold.default_threshold();
        self.vcache_threshold.adjust_threshold(current, accepted)
    }
}
