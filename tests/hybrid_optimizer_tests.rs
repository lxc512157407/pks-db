//! HybridSearchOptimizer 集成测试（从 src/ 迁移，铁律 16 合规）

use pks_db::storage::vector::hybrid_optimizer::partition::BalancedPartition;
use pks_db::storage::vector::hybrid_optimizer::scan::SharedPartitionScan;
use pks_db::storage::vector::hybrid_optimizer::{HybridSearchOptimizer, HybridStrategy};

#[test]
fn hybrid_optimizer_strategy_selection() {
    let mut opt = HybridSearchOptimizer::new();
    let s = opt.choose_strategy(123, Some(0.8), 10000);
    assert_eq!(s, HybridStrategy::PreFilter);

    let s = opt.choose_strategy(456, Some(0.1), 10000);
    assert_eq!(s, HybridStrategy::PostFilter);

    let s = opt.choose_strategy(789, Some(0.5), 10000);
    assert_eq!(s, HybridStrategy::MidFilter);

    let s = opt.choose_strategy(123, Some(0.9), 500);
    assert_eq!(s, HybridStrategy::PostFilter);
}

#[test]
fn balanced_partition_assigns_within_capacity() {
    let assignments: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, vec![i as f32 * 0.1, 10.0 - i as f32 * 0.1]))
        .collect();

    let result = BalancedPartition::assign(&assignments, 5, 25);
    assert_eq!(result.len(), 100);
    let mut counts = vec![0usize; 5];
    for (_, p) in &result {
        counts[*p] += 1;
    }
    for &c in &counts {
        assert!(c <= 25, "分区过大: {}", c);
    }
}

#[test]
fn shared_partition_scan_returns_correct_count() {
    let queries = vec![vec![1.0, 0.0], vec![0.0, 1.0]];
    let partition_data = vec![
        (0, vec![1u64, 2], vec![1.0, 0.0, 0.0, 1.0]),
        (1, vec![3u64], vec![0.5, 0.5]),
    ];
    let query_partitions = vec![vec![0, 1], vec![0]];

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);
    assert_eq!(results.len(), 2);
    assert!(results[0].len() <= 2);
    assert!(results[1].len() <= 2);
}
