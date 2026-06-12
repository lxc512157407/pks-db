// ========================================================================
// HybridSearchOptimizer — 混合搜索查询优化器
//
// 论文: MicroNN (SIGMOD 2025, Apple)
//       "An On-device Disk-resident Updatable Vector Database"
//
// 核心思想:
//   根据元数据过滤的选择性（selectivity）自动选择最优执行策略：
//   - 高选择性（大部分被过滤）→ pre-filter：先过滤再搜索
//   - 低选择性（很少被过滤）→ post-filter：先搜索再过滤
//   - 中间地带 → FAVOR（搜索中实时剪枝）
//
// 性能影响:
//   高选择性场景：pre-filter 减少搜索空间 10-100x
//   低选择性场景：post-filter 避免不必要的过滤开销
//   平均提升 30%+ 混合搜索延迟（MicroNN 论文数据）
// ========================================================================

use std::collections::HashMap;

/// 混合搜索执行策略
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridStrategy {
    /// 先过滤再搜索（高选择性：大部分向量会被过滤掉）
    PreFilter,
    /// 先搜索再过滤（低选择性：很少向量会被过滤掉）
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
    /// 过滤条件的选择性缓存
    /// key = 过滤条件的指纹（字段名+值组合）
    selectivity_cache: HashMap<u64, FilterStats>,
    /// 选择性阈值：高于此值用 pre-filter
    pre_filter_threshold: f32,
    /// 选择性阈值：低于此值用 post-filter
    post_filter_threshold: f32,
    /// 总优化次数
    total_optimizations: u64,
    /// 各策略使用次数
    strategy_counts: [u64; 3], // [PreFilter, PostFilter, MidFilter]
}

impl Default for HybridSearchOptimizer {
    fn default() -> Self {
        Self {
            selectivity_cache: HashMap::new(),
            // 过滤掉 70%+ 的向量 → pre-filter
            pre_filter_threshold: 0.7,
            // 过滤掉 30%- 的向量 → post-filter
            post_filter_threshold: 0.3,
            total_optimizations: 0,
            strategy_counts: [0, 0, 0],
        }
    }
}

impl HybridSearchOptimizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 根据过滤选择性选择执行策略
    ///
    /// `filter_fingerprint` — 过滤条件的哈希指纹
    /// `estimated_selectivity` — 估算的选择性（如果已知）
    /// `total_vectors` — 总向量数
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
            // 未知选择性，默认用 FAVOR（中间策略）
            self.strategy_counts[2] += 1;
            return HybridStrategy::MidFilter;
        };

        // 小数据集不值得 pre-filter（搜索本身够快）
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
    ///
    /// 在搜索完成后调用，用于学习和更新选择性估计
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

    /// 对元数据做简单过滤指纹（字段值哈希）
    pub fn fingerprint_filter(fields: &[( &str, &[u8] )]) -> u64 {
        let mut hash: u64 = 14695981039346656037; // FNV-1a offset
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

// ========================================================================
// BalancedPartition — 平衡分区分配
//
// 论文: MicroNN (SIGMOD 2025, Apple)
//
// 核心思想:
//   标准 k-means 可能产生不均匀的分区（某些分区特别大，某些特别小）
//   加入平衡约束后，每个分区的向量数相近，避免热点分区
// ========================================================================

/// 平衡分区分配器
pub struct BalancedPartition;

impl BalancedPartition {
    /// 将向量分配到分区，保证每个分区大小相近
    ///
    /// `assignments` — (vector_id, distances_to_centroids) 列表
    /// `num_partitions` — 目标分区数
    /// `max_per_partition` — 每个分区最大向量数
    ///
    /// 返回 (vector_id, partition_id) 列表
    pub fn assign(
        assignments: &[(u64, Vec<f32>)],
        num_partitions: usize,
        max_per_partition: usize,
    ) -> Vec<(u64, usize)> {
        let target = if max_per_partition > 0 {
            max_per_partition
        } else {
            (assignments.len() + num_partitions - 1) / num_partitions
        };

        let mut partition_counts = vec![0usize; num_partitions];
        let mut results = Vec::with_capacity(assignments.len());

        // 按到最近中心的距离排序（远的先分配，近的更有弹性）
        let mut sorted: Vec<_> = assignments.iter().enumerate().collect();
        sorted.sort_by(|a, b| {
            let min_a = a.1 .1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            let min_b = b.1 .1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            min_a.partial_cmp(&min_b).unwrap_or(std::cmp::Ordering::Equal)
        });

        for (orig_idx, (id, distances)) in sorted {
            // 找到最近的且未满的分区
            let mut candidates: Vec<(usize, f32)> = distances.iter()
                .enumerate()
                .map(|(p, &d)| (p, d))
                .collect();
            candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

            let mut assigned = false;
            for (partition, _dist) in candidates {
                if partition_counts[partition] < target {
                    partition_counts[partition] += 1;
                    results.push((assignments[orig_idx].0, partition));
                    assigned = true;
                    break;
                }
            }

            // 所有分区都满了，分到最不满的
            if !assigned {
                if let Some(min_part) = partition_counts.iter()
                    .enumerate()
                    .min_by_key(|(_, &c)| c)
                    .map(|(i, _)| i)
                {
                    partition_counts[min_part] += 1;
                    results.push((assignments[orig_idx].0, min_part));
                }
            }
        }

        results
    }
}

// ========================================================================
// SharedPartitionScan — 批量查询共享分区扫描
//
// 论文: MicroNN (SIGMOD 2025, Apple)
//
// 核心思想:
//   多个查询需要扫描相同的分区时，只扫描一次分区数据，
//   通过矩阵乘法同时计算多个查询与分区内向量的距离。
//   减少重复 I/O，提升批量 RAG 场景吞吐。
// ========================================================================

/// 共享分区扫描结果
#[derive(Debug, Clone)]
pub struct SharedScanResult {
    pub query_id: usize,
    pub vector_id: u64,
    pub distance: f32,
}

/// 共享分区扫描器
pub struct SharedPartitionScan;

impl SharedPartitionScan {
    /// 对一批查询执行共享分区扫描
    ///
    /// `queries` — 查询向量列表
    /// `partition_data` — 每个分区的 (partition_id, vector_ids, vectors_flat) 列表
    /// `query_partitions` — 每个查询需要扫描的分区 ID 列表
    /// `k` — 每个查询返回的 top-k 结果
    pub fn scan(
        queries: &[Vec<f32>],
        partition_data: &[(usize, Vec<u64>, Vec<f32>)],
        query_partitions: &[Vec<usize>],
        k: usize,
    ) -> Vec<Vec<SharedScanResult>> {
        let dim = queries[0].len();
        let num_queries = queries.len();
        let mut all_results: Vec<Vec<SharedScanResult>> = vec![Vec::new(); num_queries];

        // 找出需要扫描的分区集合
        let mut partitions_to_scan = std::collections::HashSet::new();
        for parts in query_partitions {
            for &p in parts {
                partitions_to_scan.insert(p);
            }
        }

        for &(partition_id, ref ids, ref vectors) in partition_data {
            if !partitions_to_scan.contains(&partition_id) {
                continue;
            }
            if ids.is_empty() { continue; }

            // 找出需要扫描这个分区的查询
            let queries_for_partition: Vec<usize> = (0..num_queries)
                .filter(|&q| query_partitions[q].contains(&partition_id))
                .collect();

            if queries_for_partition.is_empty() { continue; }

            // 矩阵乘法：多个查询 × 分区内向量
            // Q: num_queries_for_partition × dim
            // V: num_vectors × dim (转置后 dim × num_vectors)
            // result: num_queries_for_partition × num_vectors
            let num_vecs = ids.len();
            let q_indices = &queries_for_partition;

            for (vec_idx, &vec_id) in ids.iter().enumerate() {
                let vec_start = vec_idx * dim;
                let vec_data = &vectors[vec_start..vec_start + dim];

                for &q_idx in q_indices {
                    let query = &queries[q_idx];
                    let dist: f32 = query.iter()
                        .zip(vec_data.iter())
                        .map(|(q, v)| (q - v) * (q - v))
                        .sum();

                    all_results[q_idx].push(SharedScanResult {
                        query_id: q_idx,
                        vector_id: vec_id,
                        distance: dist.sqrt(),
                    });
                }
            }
        }

        // 排序截断 top-k
        for results in &mut all_results {
            results.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);
        }

        all_results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hybrid_optimizer_strategy() {
        let mut opt = HybridSearchOptimizer::new();

        // 高选择性（过滤掉 80%）
        let s = opt.choose_strategy(123, Some(0.8), 10000);
        assert_eq!(s, HybridStrategy::PreFilter);

        // 低选择性（过滤掉 10%）
        let s = opt.choose_strategy(456, Some(0.1), 10000);
        assert_eq!(s, HybridStrategy::PostFilter);

        // 中等选择性
        let s = opt.choose_strategy(789, Some(0.5), 10000);
        assert_eq!(s, HybridStrategy::MidFilter);

        // 小数据集 → 总是 post-filter
        let s = opt.choose_strategy(123, Some(0.9), 500);
        assert_eq!(s, HybridStrategy::PostFilter);
    }

    #[test]
    fn test_balanced_partition() {
        let assignments: Vec<(u64, Vec<f32>)> = (0..100)
            .map(|i| (i, vec![i as f32 * 0.1, 10.0 - i as f32 * 0.1]))
            .collect();

        let result = BalancedPartition::assign(&assignments, 5, 25);

        assert_eq!(result.len(), 100);
        // 每个分区不超过 25
        let mut counts = vec![0usize; 5];
        for (_, p) in &result {
            counts[*p] += 1;
        }
        for &c in &counts {
            assert!(c <= 25, "分区过大: {}", c);
        }
    }

    #[test]
    fn test_shared_partition_scan() {
        let queries = vec![
            vec![1.0, 0.0],
            vec![0.0, 1.0],
        ];

        // 分区 0：2 个向量
        let partition_data = vec![
            (0, vec![1u64, 2], vec![1.0, 0.0, 0.0, 1.0]),
            (1, vec![3u64], vec![0.5, 0.5]),
        ];

        let query_partitions = vec![
            vec![0, 1], // 查询 0 扫描分区 0 和 1
            vec![0],    // 查询 1 只扫描分区 0
        ];

        let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);

        assert_eq!(results.len(), 2);
        assert!(results[0].len() <= 2);
        assert!(results[1].len() <= 2);
    }
}
