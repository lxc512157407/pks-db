//! 混合搜索优化器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: MicroNN (SIGMOD 2025, Apple)
//! 根据元数据过滤的选择性（selectivity）自动选择最优执行策略。

use std::collections::HashMap;

/// 混合搜索执行策略
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridStrategy {
    /// 先过滤再搜索（高选择性）
    Pre,
    /// 先搜索再过滤（低选择性）
    Post,
    /// 搜索中实时剪枝（中等选择性：FAVOR 策略）
    Mid,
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
    pub fn new() -> Self {
        Self::default()
    }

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
            // 读取 sample_count 字段，评估缓存统计的可靠性
            tracing::debug!(
                cached_sample_count = stats.sample_count,
                cached_selectivity = stats.selectivity,
                "using cached selectivity statistics"
            );
            stats.selectivity
        } else {
            self.strategy_counts[2] += 1;
            return HybridStrategy::Mid;
        };

        if total_vectors < 1000 {
            self.strategy_counts[1] += 1;
            return HybridStrategy::Post;
        }

        let strategy = if selectivity >= self.pre_filter_threshold {
            HybridStrategy::Pre
        } else if selectivity <= self.post_filter_threshold {
            HybridStrategy::Post
        } else {
            HybridStrategy::Mid
        };

        match strategy {
            HybridStrategy::Pre => self.strategy_counts[0] += 1,
            HybridStrategy::Post => self.strategy_counts[1] += 1,
            HybridStrategy::Mid => self.strategy_counts[2] += 1,
        }

        strategy
    }

    /// 记录过滤结果（更新选择性统计）
    ///
    /// 🟡-2 审计（已修复）：原 selectivity_cache 无淘汰，每个不同 filter 指纹永久留存。
    /// 现加 MAX_SELECTIVITY_CACHE=10000 上限，超出时清空重建（旧过滤选择性已体现在历史策略选择中）。
    pub fn record_filter_result(
        &mut self,
        filter_fingerprint: u64,
        total_candidates: usize,
        passed_count: usize,
    ) {
        const MAX_SELECTIVITY_CACHE: usize = 10000;
        if total_candidates == 0 {
            return;
        }

        // H34/HO1 修复：selectivity 应为通过率（passed/total），而非过滤率。
        // choose_strategy 依据高 selectivity → PreFilter 的语义设计，
        // 之前 1.0 - passed/total 会导致策略选择与论文相反。
        let selectivity = passed_count as f32 / total_candidates as f32;
        let new_stats = FilterStats {
            selectivity,
            sample_count: total_candidates,
        };

        self.selectivity_cache.insert(filter_fingerprint, new_stats);
        if self.selectivity_cache.len() > MAX_SELECTIVITY_CACHE {
            self.selectivity_cache.clear();
        }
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

    /// 将搜索候选空间分区，保证每个分区大小相近
    ///
    /// 使用 BalancedPartition 约束分配，避免标准 k-means 的分区不均问题。
    pub fn partition_search_space(
        &self,
        assignments: &[(u64, Vec<f32>)],
        num_partitions: usize,
    ) -> Vec<(u64, usize)> {
        if assignments.is_empty() || num_partitions == 0 {
            return Vec::new();
        }
        let max_per_partition = assignments.len().div_ceil(num_partitions);
        super::partition::BalancedPartition::assign(assignments, num_partitions, max_per_partition)
    }

    /// 对一批查询执行共享分区扫描
    ///
    /// 多个查询需要扫描相同分区时，只扫描一次分区数据，
    /// 通过同时计算多个查询的距离来减少重复 I/O。
    pub fn shared_partition_scan(
        &self,
        queries: &[Vec<f32>],
        partition_data: &[(usize, Vec<u64>, Vec<f32>)],
        query_partitions: &[Vec<usize>],
        k: usize,
    ) -> Vec<Vec<super::scan::SharedScanResult>> {
        super::scan::SharedPartitionScan::scan(queries, partition_data, query_partitions, k)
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
