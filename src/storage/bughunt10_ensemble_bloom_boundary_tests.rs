//! ROUND-BugHunt-10: ensemble_bloom 边界/异常测试
//!
//! 目标：EnsembleLearnedBloomFilter + LetheContinualLearner
//! - backup_bits_count=0 除零 panic
//! - NaN 特征污染 oracle 权重
//! - 零 oracle 退化行为
//! - Lethe NaN target/features 权重腐败
//! - 特征维度不匹配

use crate::storage::vector::ensemble_bloom::{EnsembleLearnedBloomFilter, LetheContinualLearner};
use std::panic::catch_unwind;

// ============================================================
// EnsembleLearnedBloomFilter 测试
// ============================================================

#[test]
fn ensemble_bloom_basic_insert_contains() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);
    bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    bf.insert(&[0.0, 1.0, 0.0, 0.0]);
    assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
    assert!(bf.contains(&[0.0, 1.0, 0.0, 0.0]));
}

#[test]
fn ensemble_bloom_contains_absent() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);
    bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    // 零假阳性不保证，但测试非插入项可能返回 false
    let _ = bf.contains(&[0.9, 0.1, 0.1, 0.1]);
}

#[test]
fn ensemble_bloom_backup_bits_count_zero_does_not_panic_on_insert() {
    // BUG: backup_bits_count=0 → backup_size=0 → insert 中 hash % 0 panic
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 0);
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    }));
    assert!(result.is_ok(), "backup_bits_count=0 时 insert 不应 panic");
    assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
}

#[test]
fn ensemble_bloom_backup_bits_count_zero_does_not_panic_on_contains() {
    // BUG: backup_bits_count=0 → backup_size=0 → contains 中 hash % 0 panic
    let bf = EnsembleLearnedBloomFilter::new(4, 1, 0);
    // 1 oracle，可能 majority 命中就提前返回，需要 oracle 投 false
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = bf.contains(&[1.0, 0.0, 0.0, 0.0]);
    }));
    assert!(
        result.is_ok(),
        "backup_bits_count=0 且 oracle 不命中时 contains 不应 panic"
    );
}

#[test]
fn ensemble_bloom_zero_oracles_degrades_to_backup_only() {
    // 零 oracle：majority 永远 false，完全依赖 backup bits
    let mut bf = EnsembleLearnedBloomFilter::new(4, 0, 1024);
    bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
}

#[test]
fn ensemble_bloom_empty_features_insert_and_contains() {
    let mut bf = EnsembleLearnedBloomFilter::new(0, 3, 1024);
    bf.insert(&[]);
    assert!(bf.contains(&[]));
}

#[test]
fn ensemble_bloom_nan_features_in_insert_does_not_panic() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);
    // NaN 被 hash_features 转为 bytes，不会 panic
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.insert(&[f32::NAN, 0.0, 0.0, 0.0]);
    }));
    assert!(result.is_ok());
}

#[test]
fn ensemble_bloom_inf_features_in_insert_does_not_panic() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.insert(&[f32::INFINITY, 0.0, 0.0, 0.0]);
    }));
    assert!(result.is_ok());
}

#[test]
fn ensemble_bloom_train_oracles_with_nan_features() {
    // NaN 特征会污染 oracle 权重为 NaN
    let mut bf = EnsembleLearnedBloomFilter::new(2, 1, 1024);
    bf.insert(&[1.0, 0.0]);
    // 训练前 contains 正常
    let before = bf.contains(&[1.0, 0.0]);

    bf.train_oracles(&[vec![f32::NAN, f32::NAN]]);

    // 非有限 negative 应被忽略，训练不应污染 oracle
    let after = bf.contains(&[1.0, 0.0]);
    assert!(before, "训练前正常命中");
    assert!(after, "NaN negative 不应污染 oracle 导致已插入项丢失");
}

#[test]
fn ensemble_bloom_train_oracles_empty_positive_set() {
    // 无插入时训练不崩溃
    let mut bf = EnsembleLearnedBloomFilter::new(2, 1, 1024);
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.train_oracles(&[vec![0.1, 0.2]]);
    }));
    assert!(result.is_ok());
}

#[test]
fn ensemble_bloom_train_oracles_empty_negatives() {
    let mut bf = EnsembleLearnedBloomFilter::new(2, 1, 1024);
    bf.insert(&[1.0, 0.0]);
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.train_oracles(&[]);
    }));
    assert!(result.is_ok());
}

#[test]
fn ensemble_bloom_train_oracles_mismatched_dimension() {
    // 正样本维度与 oracle 不一致：predict 中 min(dim) 截断
    let mut bf = EnsembleLearnedBloomFilter::new(4, 1, 1024);
    bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    // 训练用的 negative 维度不匹配
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        bf.train_oracles(&[vec![0.1]]); // 1 维 vs 4 维 oracle
    }));
    assert!(result.is_ok());
}

#[test]
fn ensemble_bloom_feature_dim_zero_new_does_not_panic() {
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _bf = EnsembleLearnedBloomFilter::new(0, 3, 1024);
    }));
    assert!(result.is_ok());
    // dim=0 → LearnedOracle::new(0) → scale = (2.0/0).sqrt() = inf，但 weights 为空不影响
}

#[test]
fn ensemble_bloom_large_backup_bits_does_not_panic() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 65536);
    for i in 0..100 {
        bf.insert(&[i as f32, 0.0, 0.0, 0.0]);
    }
    // 查询已插入的项
    assert!(bf.contains(&[0.0, 0.0, 0.0, 0.0]));
}

#[test]
fn ensemble_bloom_many_oracles() {
    let mut bf = EnsembleLearnedBloomFilter::new(4, 7, 1024);
    bf.insert(&[1.0, 0.0, 0.0, 0.0]);
    bf.insert(&[0.0, 1.0, 0.0, 0.0]);
    assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
    assert!(bf.contains(&[0.0, 1.0, 0.0, 0.0]));
}

// ============================================================
// LetheContinualLearner 测试
// ============================================================

#[test]
fn lethe_basic_learn_and_predict() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.8);
    lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.9);
    lethe.learn_task("B", &[0.0, 1.0, 0.0], 0.6);

    let pred_a = lethe.predict("A", &[1.0, 0.0, 0.0]);
    assert!(pred_a.is_some());
    assert!(pred_a.unwrap().is_finite());

    let (total, active, avg) = lethe.stats();
    assert_eq!(total, 2);
    assert!(active <= total);
    assert!(avg >= 0.0);
}

#[test]
fn lethe_nan_target_in_learn_task_does_not_panic() {
    // BUG: NaN target → error=NaN → 权重被污染为 NaN
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0], 0.5); // 正常学习
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        lethe.learn_task("A", &[1.0, 0.0], f32::NAN);
    }));
    assert!(result.is_ok());
    // 验证：NaN target 被忽略，不污染已有权重
    let pred = lethe.predict("A", &[1.0, 0.0]);
    assert!(pred.is_some());
    assert!(pred.unwrap().is_finite(), "NaN target 不应污染权重");
}

#[test]
fn lethe_nan_features_in_learn_task_does_not_panic() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0], 0.5); // 正常学习
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        lethe.learn_task("A", &[f32::NAN, 0.0], 0.8);
    }));
    assert!(result.is_ok());
    // NaN 特征被忽略，不污染已有权重
    let pred = lethe.predict("A", &[1.0, 0.0]);
    assert!(pred.is_some());
    assert!(pred.unwrap().is_finite(), "NaN 特征不应污染权重");
}

#[test]
fn lethe_empty_features_learn_and_predict() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[], 0.5);
    // 空特征 → 权重为空 → predict 返回 0.0
    let pred = lethe.predict("A", &[]);
    assert_eq!(pred, Some(0.0));
}

#[test]
fn lethe_mismatched_feature_dims_does_not_panic() {
    let mut lethe = LetheContinualLearner::new();
    // 用 3 维特征学习
    lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.8);
    // 用不同维度 predict：取 min 截断
    let pred_short = lethe.predict("A", &[1.0]);
    assert!(pred_short.is_some());
    assert!(pred_short.unwrap().is_finite());

    let pred_long = lethe.predict("A", &[1.0, 0.0, 0.0, 0.0]);
    assert!(pred_long.is_some());
    assert!(pred_long.unwrap().is_finite());
}

#[test]
fn lethe_learn_task_mismatched_dims_second_call() {
    // 首次 3 维，二次用 2 维 → zip 取 min，部分权重不更新
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.8);
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        lethe.learn_task("A", &[1.0, 0.0], 0.9); // 2 维 vs 已有 3 维
    }));
    assert!(result.is_ok());
    let pred = lethe.predict("A", &[1.0, 0.0, 0.0]);
    assert!(pred.is_some());
    assert!(pred.unwrap().is_finite());
}

#[test]
fn lethe_predict_nonexistent_task() {
    let mut lethe = LetheContinualLearner::new();
    assert_eq!(lethe.predict("nonexistent", &[1.0, 0.0]), None);
}

#[test]
fn lethe_predict_nan_features() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0], 0.5);
    let pred = lethe.predict("A", &[f32::NAN, 0.0]);
    assert_eq!(pred, None);
}

#[test]
fn lethe_max_units_eviction() {
    // max_units=2，插入 3 个任务触发驱逐
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0], 0.8);
    lethe.learn_task("B", &[0.0, 1.0], 0.6);
    lethe.learn_task("C", &[1.0, 1.0], 0.7);

    // A、B、C 中至少有一个被驱逐（因 max_units=100，实际上不会被驱逐）
    // 验证不 panic
    let (total, _, _) = lethe.stats();
    assert_eq!(total, 3); // max_units=100，不会驱逐
}

#[test]
fn lethe_stats_empty() {
    let lethe = LetheContinualLearner::new();
    let (total, active, avg) = lethe.stats();
    assert_eq!(total, 0);
    assert_eq!(active, 0);
    assert_eq!(avg, 0.0);
}

#[test]
fn lethe_default_has_correct_initial_state() {
    let lethe = LetheContinualLearner::new();
    let (total, active, _) = lethe.stats();
    assert_eq!(total, 0);
    assert_eq!(active, 0);
}

#[test]
fn lethe_repeated_learning_updates_importance() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("A", &[1.0, 0.0], 0.5);
    for _ in 0..10 {
        lethe.learn_task("A", &[1.0, 0.0], 0.6);
    }
    // 多次学习后 importance 应该增长
    let (total, _, avg_importance) = lethe.stats();
    assert_eq!(total, 1);
    assert!(avg_importance > 0.5, "importance 应随访问次数增长");
}

#[test]
fn lethe_learn_task_empty_task_id() {
    let mut lethe = LetheContinualLearner::new();
    lethe.learn_task("", &[1.0, 0.0], 0.5);
    lethe.learn_task("", &[1.0, 0.0], 0.8); // 同空 task_id，应更新而非新增
    let (total, _, _) = lethe.stats();
    assert_eq!(total, 1);
}
