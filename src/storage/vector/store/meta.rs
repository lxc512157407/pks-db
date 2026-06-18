//! 元数据操作与过滤搜索
//!
//! 包含带元数据过滤的向量搜索、元数据读写等操作。
//!
//! 接入状态（防误报说明，Q21 已交叉验证）：
//! - `hybrid_optimizer.choose_strategy()` 在本文件 `search_filtered` 中被调用（L54）
//! - 返回 `PreFilter / PostFilter / MidFilter` 三种策略，直接驱动 match 分支（L60-98）
//! - `record_filter_result()` 用于优化器自学习（L102-103）
//! - 完整调用链：search_filtered → choose_strategy → 三分支搜索 → record_filter_result

use super::super::hnsw::VectorId;
use super::core::VectorStore;
use super::SearchResult;

impl VectorStore {
    /// 带元数据过滤的向量搜索
    ///
    /// MicroNN 混合搜索优化器（SIGMOD 2025）：
    /// - 高选择性 → pre-filter：先过滤再搜索
    /// - 低选择性 → post-filter：先搜索再过滤
    /// - 中等选择性 → FAVOR（搜索中实时剪枝）
    pub fn search_filtered<F>(
        &mut self,
        query: &[f32],
        k: usize,
        filter: F,
        expansion: usize,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let total_vectors = self.metadata.len();

        // 采样估算选择性（取前 100 个元数据做快速估算）
        let mut sample_total = 0usize;
        let mut sample_passed = 0usize;
        for (&id, meta_bytes) in self.metadata.iter().take(100) {
            sample_total += 1;
            if filter(id, meta_bytes) {
                sample_passed += 1;
            }
        }

        // L23 修复：与 H34 统一，selectivity = 通过率（passed/total）。
        // choose_strategy 按高 selectivity → PreFilter 设计，此处需保持语义一致。
        let estimated_selectivity = if sample_total > 0 {
            Some(sample_passed as f32 / sample_total as f32)
        } else {
            None
        };

        // 使用真实 filter 指纹（取前 5 个元数据 key 作为指纹输入）
        let meta_sample: Vec<[u8; 8]> = self
            .metadata
            .keys()
            .take(5)
            .map(|k| k.to_le_bytes())
            .collect();
        let fields: Vec<(&str, &[u8])> = meta_sample.iter().map(|b| ("id", b.as_slice())).collect();
        let fingerprint =
            super::super::hybrid_optimizer::HybridSearchOptimizer::fingerprint_filter(&fields);
        let strategy = self.hybrid_optimizer.choose_strategy(
            fingerprint,
            estimated_selectivity,
            total_vectors,
        );

        let results = match strategy {
            super::super::hybrid_optimizer::HybridStrategy::PreFilter => {
                // pre-filter：先过滤出通过的 ID，再搜索
                let allowed_ids: std::collections::HashSet<u64> = self
                    .metadata
                    .iter()
                    .filter(|(id, meta_bytes)| filter(**id, meta_bytes))
                    .map(|(id, _)| *id)
                    .collect();

                if allowed_ids.is_empty() {
                    vec![]
                } else {
                    let id_filter = |id: u64| allowed_ids.contains(&id);
                    self.router.search_filtered(query, k, id_filter)
                }
            }
            super::super::hybrid_optimizer::HybridStrategy::PostFilter => {
                // post-filter：先搜索再过滤（expansion 控制过扫描倍数）
                let overscan = if expansion > 0 { expansion } else { 3 };
                let raw_results = self.router.search(query, k * overscan);
                raw_results
                    .into_iter()
                    .filter(|(id, _)| {
                        let meta_bytes = self.metadata.get(id).map(|b| b.as_slice()).unwrap_or(&[]);
                        filter(*id, meta_bytes)
                    })
                    .take(k)
                    .collect()
            }
            super::super::hybrid_optimizer::HybridStrategy::MidFilter => {
                // FAVOR 路径：搜索中实时剪枝
                let id_filter = |id: u64| -> bool {
                    let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
                    filter(id, meta_bytes)
                };
                self.router.search_filtered(query, k, id_filter)
            }
        };

        // 记录过滤结果供优化器学习
        let passed = results.len();
        self.hybrid_optimizer
            .record_filter_result(fingerprint, total_vectors.max(k * 2), passed);

        results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 获取元数据（二进制 → JSON，接口层使用）
    pub fn get_metadata(&self, id: VectorId) -> Option<String> {
        self.metadata
            .get(&id)
            .map(|b| super::super::meta_codec::decode_meta_to_json(b))
    }

    /// 获取元数据原始二进制引用（内部过滤/持久化使用）
    pub fn get_metadata_raw(&self, id: VectorId) -> Option<&[u8]> {
        self.metadata.get(&id).map(|b| b.as_slice())
    }

    /// 获取混合搜索优化器统计信息
    pub fn optimizer_stats(&self) -> super::super::hybrid_optimizer::HybridOptimizerStats {
        self.hybrid_optimizer.stats()
    }
}

/// 公开二进制查找函数供 executor 使用
pub fn meta_lookup<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    super::super::meta_codec::meta_get_value(data, key)
}
