//! learned_index_pla::lipp 覆盖率驱动集成测试
//!
//! 覆盖目标：`LippIndex`（PLA 预测 + 零误差精确映射，消除 last-mile 搜索）。
//! 维度：train 提取精确映射（err==0 && pred==pos 命中 / 否则跳过）/ lookup 精确命中(无
//! last-mile) vs 未命中回退 PLA / exact_hit_rate 零查找与混合查询。
//! proptest 不变量：确定性 / hit_rate ∈ [0,1] / 完美线性数据全精确命中。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + proptest）。

use pks_db::storage::learned_index_pla::LippIndex;

use proptest::prelude::*;

// ── 构造与空索引 ───────────────────────────────────────────────

/// new 后无精确映射：lookup 回退 PLA（空 PLA 预测 0），需 last-mile。
#[test]
fn lipp_empty_lookup_falls_back_to_pla() {
    let mut idx = LippIndex::new(8);

    let (pos, needs_search) = idx.lookup(42.0);

    assert_eq!(pos, 0); // 空 PLA 预测 0
    assert!(needs_search, "未命中精确映射应需 last-mile");
    assert_eq!(idx.exact_hit_rate(), 0.0); // 1 次查询 0 命中
}

/// 无任何查询时 exact_hit_rate 为 0.0（total==0 早返回分支）。
#[test]
fn lipp_exact_hit_rate_zero_before_any_lookup() {
    let idx = LippIndex::new(8);

    assert_eq!(idx.exact_hit_rate(), 0.0);
}

// ── train 精确映射提取 ─────────────────────────────────────────

/// 完美线性数据：PLA 零误差，所有训练键进入精确映射，lookup 无需 last-mile。
#[test]
fn lipp_train_linear_data_all_exact_hits() {
    let mut idx = LippIndex::new(8);

    // keys=[1,2,3,4], positions=[0,10,20,30]：每段两点共线 → PLA 零误差
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    // 训练键精确命中，无需 last-mile
    assert_eq!(idx.lookup(1.0), (0, false));
    assert_eq!(idx.lookup(2.0), (10, false));
    assert_eq!(idx.lookup(4.0), (30, false));
    // 3 次查询全命中 → hit_rate == 1.0
    assert!((idx.exact_hit_rate() - 1.0).abs() < 1e-9);
}

/// 非 PLA-精确的键（PAV 改动后 pred != 原始位置）不进入精确映射。
#[test]
fn lipp_train_non_exact_key_skipped_from_exact_map() {
    let mut idx = LippIndex::new(8);

    // [100, 0] 非单调 → PAVA 池化为 [50,50]，predict(1.0)=50 != 100 → 不入精确映射
    idx.train(&[1.0, 2.0], &[100, 0]);

    // 查询走 PLA 回退（需 last-mile）
    let (pos, needs_search) = idx.lookup(1.0);
    assert!(needs_search, "非精确键应回退 PLA");
    assert_eq!(pos, 50); // PLA 预测（PAV 后 50）
}

// ── lookup 回退路径 ────────────────────────────────────────────

/// 查询未训练的中间键：不在精确映射 → 回退 PLA，需 last-mile。
#[test]
fn lipp_lookup_untrained_key_needs_search() {
    let mut idx = LippIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    // 2.5 不是训练键 → 不在精确映射
    let (_pos, needs_search) = idx.lookup(2.5);

    assert!(needs_search, "非训练键应需 last-mile");
}

/// 混合查询后 exact_hit_rate == hits/total。
#[test]
fn lipp_hit_rate_after_mixed_lookups() {
    let mut idx = LippIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]); // 两键均精确

    idx.lookup(1.0); // 命中
    idx.lookup(2.0); // 命中
    idx.lookup(1.5); // 未命中（非训练键）
    idx.lookup(2.5); // 未命中

    // 4 次查询，2 命中 → 0.5
    assert!((idx.exact_hit_rate() - 0.5).abs() < 1e-9);
}

// ── proptest 不变量 ────────────────────────────────────────────

proptest! {
    /// 不变量：lookup 确定——同键两次结果完全相同。
    #[test]
    fn prop_lookup_deterministic(
        positions in proptest::collection::vec(0u64..5000, 1..40)
    ) {
        let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
        let mut idx = LippIndex::new(8);
        idx.train(&keys, &positions);

        for k in 0..positions.len() {
            let a = idx.lookup(k as f64);
            let b = idx.lookup(k as f64);
            // 注意：lookup 累计计数，故比较 (pos, needs_search) 而非含计数状态
            prop_assert_eq!(a.0, b.0);
            prop_assert_eq!(a.1, b.1);
        }
    }

    /// 不变量：exact_hit_rate 恒落在 [0, 1]，且 exact_hits <= total_lookups。
    #[test]
    fn prop_hit_rate_in_unit_interval(
        positions in proptest::collection::vec(0u64..5000, 1..40),
        extra_lookups in 0u32..20
    ) {
        let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
        let mut idx = LippIndex::new(8);
        idx.train(&keys, &positions);

        for k in 0..positions.len() {
            idx.lookup(k as f64);
        }
        // 额外查询训练范围外的键（必未命中）
        for j in 0..extra_lookups {
            idx.lookup(positions.len() as f64 + 0.5 + j as f64);
        }

        let rate = idx.exact_hit_rate();
        prop_assert!(rate >= 0.0 && rate <= 1.0, "rate={} 越界", rate);
    }

    /// 不变量：完美线性整数数据（positions = i*c）→ PLA 零误差 → 全部训练键精确命中。
    #[test]
    fn prop_perfectly_linear_data_all_exact(c in 1u64..50, n in 2usize..40) {
        let keys: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let positions: Vec<u64> = (0..n).map(|i| i as u64 * c).collect();
        let mut idx = LippIndex::new(8);
        idx.train(&keys, &positions);

        for i in 0..n {
            let (pos, needs_search) = idx.lookup(i as f64);
            prop_assert!(!needs_search, "线性数据键 {} 应精确命中", i);
            prop_assert_eq!(pos, i as u64 * c);
        }
        // 全精确 → hit_rate == 1.0
        prop_assert!((idx.exact_hit_rate() - 1.0).abs() < 1e-9);
    }
}
