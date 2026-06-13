//! 混合搜索优化器
//!
//! 论文: MicroNN (SIGMOD 2025, Apple)
//! 根据元数据过滤的选择性（selectivity）自动选择最优执行策略。

use std::collections::HashMap;

/// 混合搜索执行策略
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridStrategy {
    /// 先过滤再搜索（高选择性）
    PreFilter,
    /// 先搜索再过滤（低选择性）
    PostFilter,
    /// 搜索中实时剪枝（中等选择性：FAVOR 策略）
    MidFilter,
}

/// 过滤选择性统计
#[derive(Debug, Clone)]
pub struct FilterStats {
    /// 过滤条件的命中率（0.0 ~ 1.0）
    pub selectivity: f32,
    /// 样本数量
    pub sample_count: usize,
}

/// 混合搜索优化器
#[derive(Debug, Clone)]
pub struct HybridSearchOptimizer {
    pub(crate) selectivity_cache: HashMap<u64, FilterStats>,
    pub(crate) pre_filter_threshold: f32,
    pub(crate) post_filter_threshold: f32,
    pub(crate) total_optimizations: u64,
    pub(crate) strategy_counts: [u64; 3],
}

impl Default for HybridSearchOptimizer {
    fn default() -> Self {
        Self {
            selectivity_cache: HashMap::new(),
            pre_filter_threshold: 0.7,
            post_filter_threshold: 0.3,
            total_optimizations: 0,
            strategy_counts: [0, 0, 0],
        }
    }
}

impl HybridSearchOptimizer {
    /// 创建新的优化器
    pub fn new() -> Self { Self::default() }

    /// 根据过滤选择性选择执行策略
    pub fn choose_strategy(
        &mut self,
        filter_fingerprint: u64,
        estimated_selectivity: Option<f32>,
        total_vectors: usize,
    ) -> HybridStrategy {
        self.total_optimizations += 1;

        let selectivity = if let Some(sel) = estimated_selectivity {
            sel
        } else if let Some(stats) = self.selectivity_cache.get(&filter_fingerprint) {
            stats.selectivity
        } else {
            self.strategy_counts[2] += 1;
            return HybridStrategy::MidFilter;
        };

        if total_vectors < 1000 {
            self.strategy_counts[1] += 1;
            return HybridStrategy::PostFilter;
        }

        let strategy = if selectivity >= self.pre_filter_threshold {
            HybridStrategy::PreFilter
        } else if selectivity <= self.post_filter_threshold {
            HybridStrategy::PostFilter
        } else {
            HybridStrategy::MidFilter
        };

        match strategy {
            HybridStrategy::PreFilter => self.strategy_counts[0] += 1,
            HybridStrategy::PostFilter => self.strategy_counts[1] += 1,
            HybridStrategy::MidFilter => self.strategy_counts[2] += 1,
        }

        strategy
    }

    /// 记录过滤结果（更新选择性统计）
    pub fn record_filter_result(
        &mut self,
        filter_fingerprint: u64,
        total_candidates: usize,
        passed_count: usize,
    ) {
        if total_candidates == 0 { return; }

        let selectivity = 1.0 - (passed_count as f32 / total_candidates as f32);
        let new_stats = FilterStats {
            selectivity,
            sample_count: total_candidates,
        };

        self.selectivity_cache.insert(filter_fingerprint, new_stats);
    }

    /// 对元数据做简单过滤指纹
    pub fn fingerprint_filter(fields: &[(&str, &[u8])]) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for (field, value) in fields {
            for &b in field.as_bytes() {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
            for &b in *value {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
        hash
    }

    /// 获取优化器统计
    pub fn stats(&self) -> HybridOptimizerStats {
        HybridOptimizerStats {
            total_optimizations: self.total_optimizations,
            pre_filter_count: self.strategy_counts[0],
            post_filter_count: self.strategy_counts[1],
            mid_filter_count: self.strategy_counts[2],
            cached_filters: self.selectivity_cache.len(),
        }
    }
}

/// 优化器统计
#[derive(Debug, Clone)]
pub struct HybridOptimizerStats {
    pub total_optimizations: u64,
    pub pre_filter_count: u64,
    pub post_filter_count: u64,
    pub mid_filter_count: u64,
    pub cached_filters: usize,
}
