//! ROUND-BugHunt-11：HybridOptimizer + CamalTuner 边界/异常 bug 猎杀
//!
//! 认领模块：
//! - src/storage/vector/hybrid_optimizer/optimizer.rs
//! - src/storage/vector/hybrid_optimizer/partition.rs
//! - src/storage/vector/hybrid_optimizer/scan.rs
//! - src/storage/camal_tuner/tuner.rs

use pks_db::storage::camal_tuner::{CamalTuner, CostWeights, WorkloadProfile};
use pks_db::storage::vector::hybrid_optimizer::partition::BalancedPartition;
use pks_db::storage::vector::hybrid_optimizer::scan::{SharedPartitionScan, SharedScanResult};
use pks_db::storage::vector::hybrid_optimizer::{HybridSearchOptimizer, HybridStrategy};

// ──────────────────────────────────────────────
// 1. SharedPartitionScan 边界/异常
// ──────────────────────────────────────────────

#[test]
fn scan_empty_queries_no_panic() {
    // BugHunt-11 BUG-1: queries 为空时 queries[0].len() panic
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        SharedPartitionScan::scan(&[], &[], &[], 1)
    }));
    assert!(result.is_ok(), "【异常】空 queries 不应 panic");
    let results = result.unwrap();
    assert!(results.is_empty(), "空 queries 应返回空结果");
}

#[test]
fn scan_empty_partition_data_no_panic() {
    let queries = vec![vec![1.0f32, 2.0, 3.0]];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        SharedPartitionScan::scan(&queries, &[], &[vec![]], 1)
    }));
    assert!(result.is_ok(), "【异常】空 partition_data 不应 panic");
}

#[test]
fn scan_vectors_shorter_than_expected_no_panic() {
    // BugHunt-11 BUG-2: vectors 数据不足 ids.len() * dim 时 slice OOB panic
    let queries = vec![vec![1.0f32, 2.0, 3.0, 4.0]]; // dim=4
    // ids 有 3 个，但 vectors 只有 8 个 f32（需要 3*4=12）
    let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![
        (0, vec![1, 2, 3], vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]),
    ];
    let query_partitions = vec![vec![0]];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 1)
    }));
    assert!(result.is_ok(), "【异常】vectors 数据不足不应 panic");
}

#[test]
fn scan_normal_returns_topk() {
    let queries = vec![vec![1.0f32, 0.0]];
    let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![
        (0, vec![10, 20], vec![1.0, 0.0, 2.0, 0.0]), // dim=2, 2 vecs
    ];
    let query_partitions = vec![vec![0]];
    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);
    assert_eq!(results.len(), 1, "应有 1 个查询的结果");
    assert_eq!(results[0].len(), 2, "应返回 top-2");
    // 最近的应该是 vec_id=10 (distance=0)
    assert_eq!(results[0][0].vector_id, 10, "最近邻应为 vector_id=10");
}

#[test]
fn scan_k_zero_returns_empty_per_query() {
    let queries = vec![vec![1.0f32]];
    let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![
        (0, vec![1], vec![1.0]),
    ];
    let query_partitions = vec![vec![0]];
    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 0);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_empty(), "k=0 时每个查询结果应为空");
}

#[test]
fn scan_multiple_queries_shared_partition() {
    let queries = vec![vec![1.0f32, 0.0], vec![0.0f32, 1.0]];
    let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![
        (0, vec![1, 2], vec![1.0, 0.0, 0.0, 1.0]),
    ];
    let query_partitions = vec![vec![0], vec![0]];
    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 1);
    assert_eq!(results.len(), 2);
    // query 0 最近邻是 vec 1 (dist=0)
    assert_eq!(results[0][0].vector_id, 1);
    // query 1 最近邻是 vec 2 (dist=0)
    assert_eq!(results[1][0].vector_id, 2);
}

// ──────────────────────────────────────────────
// 2. BalancedPartition 边界/异常
// ──────────────────────────────────────────────

#[test]
fn partition_assign_empty_no_panic() {
    let result = BalancedPartition::assign(&[], 4, 10);
    assert!(result.is_empty(), "【边界】空输入应返回空");
}

#[test]
fn partition_assign_zero_partitions_no_panic() {
    // BugHunt-11 BUG-3: num_partitions=0 + max_per_partition=0 导致 div_ceil 除零 panic
    let assignments = vec![(1u64, vec![1.0f32])];
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        BalancedPartition::assign(&assignments, 0, 0)
    }));
    assert!(result.is_ok(), "【异常】num_partitions=0 不应 panic");
}

#[test]
fn partition_assign_single_vector() {
    let assignments = vec![(42u64, vec![0.5f32])];
    let result = BalancedPartition::assign(&assignments, 1, 10);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 42u64);
    assert_eq!(result[0].1, 0, "唯一向量应分到分区 0");
}

#[test]
fn partition_assign_balanced_distribution() {
    let assignments: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, vec![i as f32 % 4.0]))
        .collect();
    let result = BalancedPartition::assign(&assignments, 4, 100);
    assert_eq!(result.len(), 100, "所有向量应被分配");
    // 验证每个分区不超过 max_per_partition
    let mut counts = vec![0usize; 4];
    for (_, p) in &result {
        counts[*p] += 1;
    }
    for &c in &counts {
        assert!(c <= 100, "每个分区不应超过 max_per_partition");
    }
}

// ──────────────────────────────────────────────
// 3. HybridSearchOptimizer 边界/异常
// ──────────────────────────────────────────────

#[test]
fn optimizer_choose_strategy_nan_selectivity() {
    let mut opt = HybridSearchOptimizer::new();
    let strategy = opt.choose_strategy(1, Some(f32::NAN), 10000);
    // NaN 比较：>= 0.7 和 <= 0.3 都为 false → MidFilter
    assert_eq!(
        strategy,
        HybridStrategy::MidFilter,
        "【边界】NaN selectivity 应 fallback 到 MidFilter"
    );
}

#[test]
fn optimizer_choose_strategy_high_selectivity_prefilter() {
    let mut opt = HybridSearchOptimizer::new();
    let strategy = opt.choose_strategy(1, Some(0.9), 10000);
    assert_eq!(
        strategy,
        HybridStrategy::PreFilter,
        "【功能】高 selectivity (0.9) 应选择 PreFilter"
    );
}

#[test]
fn optimizer_choose_strategy_low_selectivity_postfilter() {
    let mut opt = HybridSearchOptimizer::new();
    let strategy = opt.choose_strategy(1, Some(0.1), 10000);
    assert_eq!(
        strategy,
        HybridStrategy::PostFilter,
        "【功能】低 selectivity (0.1) 应选择 PostFilter"
    );
}

#[test]
fn optimizer_choose_strategy_small_dataset_always_postfilter() {
    let mut opt = HybridSearchOptimizer::new();
    let strategy = opt.choose_strategy(1, Some(0.9), 500); // < 1000
    assert_eq!(
        strategy,
        HybridStrategy::PostFilter,
        "【边界】小数据集 (<1000) 应总是 PostFilter"
    );
}

#[test]
fn optimizer_choose_strategy_no_selectivity_midfilter() {
    let mut opt = HybridSearchOptimizer::new();
    let strategy = opt.choose_strategy(999, None, 10000);
    assert_eq!(
        strategy,
        HybridStrategy::MidFilter,
        "【功能】无 selectivity 信息时应返回 MidFilter"
    );
}

#[test]
fn optimizer_record_and_cache_selectivity() {
    let mut opt = HybridSearchOptimizer::new();
    opt.record_filter_result(123, 100, 10); // 10% 通过率
    let strategy = opt.choose_strategy(123, None, 10000);
    assert_eq!(
        strategy,
        HybridStrategy::PostFilter,
        "【功能】低通过率应选择 PostFilter"
    );
}

#[test]
fn optimizer_record_zero_candidates_no_panic() {
    let mut opt = HybridSearchOptimizer::new();
    opt.record_filter_result(1, 0, 0);
    // 不应 panic，也不应写入缓存
    let strategy = opt.choose_strategy(1, None, 10000);
    assert_eq!(strategy, HybridStrategy::MidFilter);
}

#[test]
fn optimizer_fingerprint_deterministic() {
    let f1 = HybridSearchOptimizer::fingerprint_filter(&[("a", &[1u8, 2u8]), ("b", &[3u8])]);
    let f2 = HybridSearchOptimizer::fingerprint_filter(&[("a", &[1u8, 2u8]), ("b", &[3u8])]);
    assert_eq!(f1, f2, "【功能】相同输入应产生相同指纹");
    let f3 = HybridSearchOptimizer::fingerprint_filter(&[("a", &[1u8, 2u8])]);
    assert_ne!(f1, f3, "【功能】不同输入应产生不同指纹");
}

// ──────────────────────────────────────────────
// 4. CamalTuner 边界/异常
// ──────────────────────────────────────────────

#[test]
fn camal_new_and_default_workload() {
    let tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    assert!(tuner.best_cost() >= 0.0, "初始成本应非负");
    assert_eq!(tuner.round(), 0, "初始轮次为 0");
}

#[test]
fn camal_tune_round_returns_suggestions() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let suggestions = tuner.tune_round();
    assert_eq!(tuner.round(), 1, "调优后轮次应为 1");
    // 至少应有一些候选（可能全不如初始，suggestions 可能为空）
    // 验证 history 增长
    assert!(tuner.history().len() > 1, "调优后 history 应增长");
}

#[test]
fn camal_auto_tune_multiple_rounds() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let result = tuner.auto_tune(3);
    assert_eq!(tuner.round(), 3, "3 轮调优后 round 应为 3");
    assert!(tuner.history().len() > 3, "history 应有多条记录");
    // improvement_pct 应有限值
    assert!(
        result.improvement_pct.is_finite(),
        "【边界】improvement_pct 应为有限值"
    );
}

#[test]
fn camal_record_observation_updates_best() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_best = tuner.best_cost();
    // 记录一个更低的成本
    tuner.record_observation(tuner.best_params().clone(), initial_best * 0.5);
    assert!(
        tuner.best_cost() < initial_best,
        "【功能】更低成本应更新 best_cost"
    );
}

#[test]
fn camal_summary_after_tune() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    tuner.auto_tune(2);
    let summary = tuner.summary();
    assert_eq!(summary.rounds, 2);
    assert!(summary.configs_explored > 0);
}

#[test]
fn camal_write_heavy_workload() {
    let workload = WorkloadProfile {
        write_ratio: 0.9,
        read_ratio: 0.05,
        range_ratio: 0.05,
        data_size: 1024 * 1024 * 1024 * 10,
        key_size: 32,
        value_size: 1024,
        update_frequency: 0.6,
    };
    let mut tuner = CamalTuner::new(workload, CostWeights::default());
    tuner.auto_tune(2);
    assert!(tuner.best_cost() >= 0.0, "【边界】写密集负载成本应非负");
}

#[test]
fn camal_read_heavy_workload() {
    let workload = WorkloadProfile {
        write_ratio: 0.05,
        read_ratio: 0.9,
        range_ratio: 0.05,
        data_size: 1024 * 1024 * 1024,
        key_size: 8,
        value_size: 64,
        update_frequency: 0.01,
    };
    let mut tuner = CamalTuner::new(workload, CostWeights::default());
    tuner.auto_tune(2);
    assert!(tuner.best_cost() >= 0.0, "【边界】读密集负载成本应非负");
}
