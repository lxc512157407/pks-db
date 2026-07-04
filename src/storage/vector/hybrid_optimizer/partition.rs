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
        // BUG-FIX: num_partitions=0 时 partition_counts 为空，任何索引访问都会越界 panic。
        // 无论 max_per_partition 是否为 0，都必须提前返回。
        if num_partitions == 0 {
            return Vec::new();
        }

        let target = if max_per_partition > 0 {
            max_per_partition
        } else {
            assignments.len().div_ceil(num_partitions)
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
                // BUG-FIX: distances.len() 可能 > num_partitions，partition 索引越界 panic。
                if partition >= partition_counts.len() {
                    continue;
                }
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

// ============================================================================
// 铁律 29 阶段 1-2 测试：BalancedPartition 覆盖率测试
// ============================================================================

#[cfg(test)]
mod partition_tests {
    use super::*;

    /// 基本分区分配
    #[test]
    fn assign_basic() {
        let assignments = vec![
            (0, vec![1.0, 2.0, 3.0]),
            (1, vec![3.0, 1.0, 2.0]),
            (2, vec![2.0, 3.0, 1.0]),
        ];
        let result = BalancedPartition::assign(&assignments, 3, 1);
        assert_eq!(result.len(), 3);
    }

    /// 空输入
    #[test]
    fn assign_empty() {
        let assignments = vec![];
        let result = BalancedPartition::assign(&assignments, 3, 10);
        assert!(result.is_empty());
    }

    /// num_partitions=0 且 max_per_partition=0 不应 panic
    #[test]
    fn assign_zero_partitions_zero_max() {
        let assignments = vec![(0, vec![1.0, 2.0])];
        let result = BalancedPartition::assign(&assignments, 0, 0);
        assert!(result.is_empty());
    }

    /// max_per_partition=0 时使用自动计算
    #[test]
    fn assign_auto_max_per_partition() {
        let assignments = vec![
            (0, vec![1.0, 2.0]),
            (1, vec![2.0, 1.0]),
            (2, vec![1.5, 1.5]),
            (3, vec![3.0, 0.5]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 0);
        assert_eq!(result.len(), 4);
    }

    /// 单分区
    #[test]
    fn assign_single_partition() {
        let assignments = vec![
            (0, vec![1.0]),
            (1, vec![2.0]),
            (2, vec![3.0]),
        ];
        let result = BalancedPartition::assign(&assignments, 1, 10);
        assert_eq!(result.len(), 3);
        // 所有向量应分配到分区0
        for (_, p) in &result {
            assert_eq!(*p, 0);
        }
    }

    /// 单向量
    #[test]
    fn assign_single_vector() {
        let assignments = vec![(42, vec![1.0, 2.0, 3.0])];
        let result = BalancedPartition::assign(&assignments, 3, 1);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, 42);
    }

    /// 向量ID保留
    #[test]
    fn assign_preserves_vector_ids() {
        let assignments = vec![
            (100, vec![1.0, 2.0]),
            (200, vec![2.0, 1.0]),
            (300, vec![1.5, 1.5]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 2);
        let ids: Vec<u64> = result.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&100));
        assert!(ids.contains(&200));
        assert!(ids.contains(&300));
    }

    /// 分区计数均衡
    #[test]
    fn assign_balanced_distribution() {
        let assignments = vec![
            (0, vec![1.0, 2.0, 3.0]),
            (1, vec![2.0, 3.0, 1.0]),
            (2, vec![3.0, 1.0, 2.0]),
            (3, vec![1.0, 3.0, 2.0]),
            (4, vec![2.0, 1.0, 3.0]),
            (5, vec![3.0, 2.0, 1.0]),
        ];
        let result = BalancedPartition::assign(&assignments, 3, 2);
        assert_eq!(result.len(), 6);
        // 每个分区应有2个向量
        let mut counts = vec![0usize; 3];
        for (_, p) in &result {
            counts[*p] += 1;
        }
        for c in &counts {
            assert_eq!(*c, 2);
        }
    }

    /// 距离为NaN的处理
    #[test]
    fn assign_nan_distances() {
        let assignments = vec![
            (0, vec![f32::NAN, 2.0]),
            (1, vec![1.0, f32::NAN]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 1);
        assert_eq!(result.len(), 2);
    }

    /// 距离为无穷大的处理
    #[test]
    fn assign_infinite_distances() {
        let assignments = vec![
            (0, vec![f32::INFINITY, 2.0]),
            (1, vec![1.0, f32::INFINITY]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 1);
        assert_eq!(result.len(), 2);
    }

    /// 距离为负数的处理
    #[test]
    fn assign_negative_distances() {
        let assignments = vec![
            (0, vec![-1.0, -2.0]),
            (1, vec![-3.0, -1.0]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 1);
        assert_eq!(result.len(), 2);
    }

    /// 所有距离相同
    #[test]
    fn assign_all_same_distances() {
        let assignments = vec![
            (0, vec![1.0, 1.0, 1.0]),
            (1, vec![1.0, 1.0, 1.0]),
            (2, vec![1.0, 1.0, 1.0]),
        ];
        let result = BalancedPartition::assign(&assignments, 3, 1);
        assert_eq!(result.len(), 3);
    }

    /// 向量数超过分区容量
    #[test]
    fn assign_overflow_to_least_loaded() {
        let assignments = vec![
            (0, vec![1.0, 2.0]),
            (1, vec![1.0, 2.0]),
            (2, vec![1.0, 2.0]),
        ];
        // 2个分区，每个最多1个，但有3个向量
        let result = BalancedPartition::assign(&assignments, 2, 1);
        assert_eq!(result.len(), 3);
    }

    /// 距离为空的向量
    #[test]
    fn assign_empty_distances() {
        let assignments = vec![
            (0, vec![]),
            (1, vec![]),
        ];
        let result = BalancedPartition::assign(&assignments, 2, 1);
        assert_eq!(result.len(), 2);
    }

    // ==================== 变异攻击：panic bug 回归测试 ====================

    /// 🔴 BUG 回归：num_partitions=0 但 max_per_partition>0 不应 panic
    /// 修复前：partition_counts = vec![0; 0]，candidates 遍历后 partition_counts[partition] 越界 panic
    #[test]
    fn bug_assign_zero_partitions_with_max_no_panic() {
        let assignments = vec![(0, vec![1.0, 2.0])];
        // num_partitions=0, max_per_partition=5
        // 修复前会 panic（partition_counts 空但尝试索引）
        let result = BalancedPartition::assign(&assignments, 0, 5);
        assert!(result.is_empty(), "num_partitions=0 应返回空");
    }

    /// 🔴 BUG 回归：distances.len() > num_partitions 不应 panic
    /// 修复前：partition 索引来自 distances，可能 ≥ partition_counts.len()，越界 panic
    #[test]
    fn bug_assign_more_distances_than_partitions_no_panic() {
        // 5 个距离值，但只有 2 个分区
        let assignments = vec![
            (0, vec![1.0, 2.0, 3.0, 4.0, 5.0]),
            (1, vec![5.0, 4.0, 3.0, 2.0, 1.0]),
        ];
        // 修复前会 panic（partition=2,3,4 ≥ partition_counts.len()=2）
        let result = BalancedPartition::assign(&assignments, 2, 10);
        assert_eq!(result.len(), 2, "应分配所有向量");
        // 所有分区索引必须 < num_partitions
        for (_, p) in &result {
            assert!(*p < 2, "分区索引 {} 越界（num_partitions=2）", p);
        }
    }

    /// 🔴 BUG 回归：极端——单向量多距离少分区
    #[test]
    fn bug_assign_single_vector_many_distances_few_partitions() {
        let assignments = vec![(0, vec![0.5, 1.5, 2.5, 3.5, 4.5, 5.5])];
        let result = BalancedPartition::assign(&assignments, 3, 1);
        assert_eq!(result.len(), 1);
        assert!(result[0].1 < 3, "分区索引应在 [0,3) 内");
    }
}
