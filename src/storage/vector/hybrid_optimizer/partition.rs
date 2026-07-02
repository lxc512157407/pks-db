//! 平衡分区分配
//!
//! 实现成熟度: [Partial]
//!
//! 标准 k-means 可能产生不均匀的分区，加入平衡约束后每个分区的向量数相近。

/// 平衡分区分配器
pub struct BalancedPartition;

impl BalancedPartition {
    /// 将向量分配到分区，保证每个分区大小相近
    ///
    /// `assignments` — (vector_id, distances_to_centroids) 列表
    /// `num_partitions` — 目标分区数
    /// `max_per_partition` — 每个分区最大向量数
    pub fn assign(
        assignments: &[(u64, Vec<f32>)],
        num_partitions: usize,
        max_per_partition: usize,
    ) -> Vec<(u64, usize)> {
        let target = if max_per_partition > 0 {
            max_per_partition
        } else if num_partitions > 0 {
            assignments.len().div_ceil(num_partitions)
        } else {
            // BugHunt-11 FIX: num_partitions=0 且 max_per_partition=0 时 div_ceil 除零 panic
            return Vec::new();
        };

        let mut partition_counts = vec![0usize; num_partitions];
        let mut results = Vec::with_capacity(assignments.len());

        let mut sorted: Vec<_> = assignments.iter().enumerate().collect();
        sorted.sort_by(|a, b| {
            let min_a = a.1.1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            let min_b = b.1.1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            min_a
                .partial_cmp(&min_b)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for (orig_idx, (_id, distances)) in sorted {
            let mut candidates: Vec<(usize, f32)> =
                distances.iter().enumerate().map(|(p, &d)| (p, d)).collect();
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

            if !assigned
                && let Some(min_part) = partition_counts
                    .iter()
                    .enumerate()
                    .min_by_key(|&(_, &c)| c)
                    .map(|(i, _)| i)
            {
                partition_counts[min_part] += 1;
                results.push((assignments[orig_idx].0, min_part));
            }
        }

        results
    }
}
