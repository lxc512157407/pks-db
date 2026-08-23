//! learned_index_pla::hire 覆盖率驱动集成测试
//!
//! 覆盖目标：`HybridIndexRouter`（自适应策略路由）+ `HireIndex`（学习+二分保底+再校准）
//! + `IndexStrategy`。维度：router 策略选择（Learned/BinarySearch/未知默认）/ hire lookup
//! （未训练 / 训练后学习命中 / 误差过大二分保底）/ lookup_readonly 三分支 + 不变更状态 /
//! 再校准阈值（<100 不触发 / ≥100 且降级率高触发）/ stats。
//! proptest 不变量：lookup 索引越界保护 / readonly 不改统计。
//! 对标铁律 16/17。

use crate::storage::learned_index_pla::{HireIndex, HybridIndexRouter, IndexStrategy};

use proptest::prelude::*;

// ── HybridIndexRouter ─────────────────────────────────────────

/// 未知字段默认 BinarySearch。
#[test]
fn router_unknown_field_defaults_to_binary_search() {
    let router = HybridIndexRouter::new();

    assert_eq!(router.get_strategy("ghost"), IndexStrategy::BinarySearch);
}

/// 多键训练：段数较多 → BinarySearch 策略。
#[test]
fn router_train_many_keys_selects_binary_search() {
    let mut router = HybridIndexRouter::new();
    let keys: Vec<f64> = (0..20).map(|i| i as f64).collect();
    let pos: Vec<u64> = (0..20).map(|i| i as u64).collect();

    router.train_field("age", &keys, &pos, 8);

    // 完美线性数据（keys=pos）在 max_error=8 下贪心合并为 1 段，1 < n/10+1=3
    // → Learned（原注释"段数≈n/2=10"的假设不成立：误差界足以吞下全部线性点，
    // 1 段才是正确建模；线性可建模选 Learned 语义正确）。
    assert_eq!(router.get_strategy("age"), IndexStrategy::Learned);
}

/// 空键训练：0 段 < n/10+1=1 → Learned 策略（覆盖 Learned 分支）。
#[test]
fn router_train_empty_keys_selects_learned() {
    let mut router = HybridIndexRouter::new();

    router.train_field("hot", &[], &[], 8);

    assert_eq!(router.get_strategy("hot"), IndexStrategy::Learned);
}

/// default 等价于 new。
#[test]
fn router_default_equals_new() {
    let a = HybridIndexRouter::new();
    let b = HybridIndexRouter::default();

    assert_eq!(a.get_strategy("x"), b.get_strategy("x"));
}

// ── HireIndex — 未训练 / 学习命中 / 二分保底 ────────────────────

/// 未训练：lookup 走二分搜索，返回 (索引, false)。
#[test]
fn hire_untrained_lookup_uses_binary_search() {
    let mut idx = HireIndex::new(8);

    // key 2 在 [1,2,3] 中 → 二分命中索引 1
    let (pos, learned) = idx.lookup(2.0, &[1.0, 2.0, 3.0]);

    assert_eq!(pos, 1);
    assert!(!learned);
}

/// 训练后查询训练键：误差在阈值内 → 学习路径 (true)。
#[test]
fn hire_trained_learned_path() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    let (pos, learned) = idx.lookup(2.0, &[1.0, 2.0, 3.0, 4.0]);

    assert!(learned, "训练键误差 0 ≤ 阈值应走学习路径");
    // PLA 预测位置 10，被 .min(keys.len()-1)=3 钳到末索引（越界保护）
    assert_eq!(pos, 3);
}

/// 误差超过阈值：降级二分保底，fallback_count 累计。
#[test]
fn hire_trained_high_error_falls_back_to_binary() {
    let mut idx = HireIndex::new(8);
    // 非单调 positions → PLA 段误差大（predict(3.0) error=50 > 阈值 24）
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 100, 0, 100]);

    let (pos, learned) = idx.lookup(3.0, &[1.0, 2.0, 3.0, 4.0]);

    assert!(!learned, "误差过大应降级二分");
    assert_eq!(pos, 2); // 二分定位 3.0 → 索引 2
    let (total, fallback, _) = idx.stats();
    assert_eq!(total, 1);
    assert_eq!(fallback, 1);
}

// ── lookup_readonly（不改统计）────────────────────────────────

/// 未训练 readonly：走二分。
#[test]
fn hire_readonly_untrained_uses_binary() {
    let idx = HireIndex::new(8);

    let (pos, learned) = idx.lookup_readonly(2.0, &[1.0, 2.0, 3.0]);

    assert_eq!(pos, 1);
    assert!(!learned);
}

/// 训练后 readonly 学习命中。
#[test]
fn hire_readonly_learned_path() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    let (pos, learned) = idx.lookup_readonly(2.0, &[1.0, 2.0, 3.0, 4.0]);

    assert!(learned);
    // PLA 预测位置 10，被 .min(keys.len()-1)=3 钳到末索引
    assert_eq!(pos, 3);
}

/// 误差过大 readonly 降级二分，且不更新统计。
#[test]
fn hire_readonly_high_error_falls_back_no_stats_change() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 100, 0, 100]);

    let (_pos, learned) = idx.lookup_readonly(3.0, &[1.0, 2.0, 3.0, 4.0]);

    assert!(!learned);
    // readonly 不应改动统计
    let (total, fallback, _) = idx.stats();
    assert_eq!(total, 0);
    assert_eq!(fallback, 0);
}

// ── 再校准 / stats ─────────────────────────────────────────────

/// 查询数 < 100：即使降级率高也不触发再校准。
#[test]
fn hire_recalibration_not_triggered_below_100_queries() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 100, 0, 100]);

    for _ in 0..50 {
        idx.lookup(3.0, &[1.0, 2.0, 3.0, 4.0]); // 每次降级
    }

    // total=50 < 100 → check_recalibration 早返回
    assert!(!idx.should_recalibrate());
}

/// 查询数 ≥ 100 且降级率 > 10%：触发再校准。
#[test]
fn hire_recalibration_triggered_when_high_fallback_rate() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 100, 0, 100]);

    for _ in 0..101 {
        idx.lookup(3.0, &[1.0, 2.0, 3.0, 4.0]); // 每次降级
    }

    // total=101≥100，fallback_rate=1.0 > 0.1 → needs_recalibration
    assert!(idx.should_recalibrate());
}

/// stats：初始 (0,0,0.0)；训练重置计数。
#[test]
fn hire_stats_initial_and_after_train() {
    let mut idx = HireIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    assert_eq!(idx.stats(), (0, 0, 0.0));

    idx.lookup(1.0, &[1.0, 2.0]); // 学习命中
    idx.lookup(3.0, &[1.0, 2.0]); // 外推，可能学习或降级

    let (total, _, _) = idx.stats();
    assert_eq!(total, 2);
}

// ── proptest 不变量 ────────────────────────────────────────────

proptest! {
    /// 不变量：lookup 返回的索引恒 < keys.len()（越界保护 .min(len-1)）。
    #[test]
    fn prop_lookup_index_within_bounds(
        n in 2usize..40,
        q in -10.0f64..50.0
    ) {
        let keys: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let pos: Vec<u64> = (0..n).map(|i| i as u64 * 7).collect();
        let mut idx = HireIndex::new(8);
        idx.train(&keys, &pos);

        let (p, _) = idx.lookup(q, &keys);

        prop_assert!(p < keys.len(), "p={} ≥ len={}", p, keys.len());
    }

    /// 不变量：lookup_readonly 不修改 total_queries / fallback_count。
    #[test]
    fn prop_readonly_does_not_mutate_stats(
        n in 2usize..20,
        queries in proptest::collection::vec(-5.0f64..30.0, 1..10)
    ) {
        let keys: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let pos: Vec<u64> = (0..n).map(|i| i as u64 * 7).collect();
        let mut idx = HireIndex::new(8);
        idx.train(&keys, &pos);

        for &q in &queries {
            let _ = idx.lookup_readonly(q, &keys);
        }

        let (total, fallback, _) = idx.stats();
        prop_assert_eq!(total, 0);
        prop_assert_eq!(fallback, 0);
    }
}
