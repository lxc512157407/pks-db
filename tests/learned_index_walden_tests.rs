//! learned_index_pla::walden 覆盖率驱动集成测试
//!
//! 覆盖目标：`WaldenIndex`（工作负载感知：热点 key 高权重、按访问频率重排序）。
//! 维度：train（exact_map 提取 + weighted_keys）/ lookup（精确命中 weight>0.5 / 回退 PLA /
//! 访问计数）/ reorder_by_workload（空访问早返回 / 权重更新 / 降序排序 / exact_map 权重同步）/
//! hot_key_count（空 / 高于均值）/ total_lookups / is_reordered。
//! 注：exact_map 权重经公开 API 恒 ≥1.0，故 lookup 中 `weight > 0.5` 的 false 子分支不可达
//! （防御性死代码），不造假覆盖（铁律 9/12）。
//! proptest 不变量：lookup 确定性 / total_lookups == 调用数 / hot_key_count ≤ 不同键数。
//! 对标铁律 16/17。

use pks_db::storage::learned_index_pla::WaldenIndex;

use proptest::prelude::*;

// ── 构造与 lookup ──────────────────────────────────────────────

/// 空 lookup 回退 PLA（需 last-mile），total_lookups 累计。
#[test]
fn walden_empty_lookup_falls_back_to_pla() {
    let mut idx = WaldenIndex::new(8);

    let (pos, needs_search) = idx.lookup(42.0);

    assert_eq!(pos, 0);
    assert!(needs_search);
    assert_eq!(idx.total_lookups(), 1);
    assert!(!idx.is_reordered());
}

/// 完美线性数据：训练键进入 exact_map（weight=1.0>0.5），lookup 无 last-mile。
#[test]
fn walden_train_linear_data_exact_hits() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    assert_eq!(idx.lookup(1.0), (0, false));
    assert_eq!(idx.lookup(2.0), (10, false));
    assert_eq!(idx.lookup(4.0), (30, false));
}

/// 查询非训练键：不在 exact_map → 回退 PLA，需 last-mile。
#[test]
fn walden_lookup_untrained_key_needs_search() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    let (_pos, needs_search) = idx.lookup(2.5);

    assert!(needs_search);
}

// ── reorder_by_workload ────────────────────────────────────────

/// 无任何查询时 reorder 是 no-op（access_count 为空早返回），reordered 保持 false。
#[test]
fn walden_reorder_noop_without_access() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    idx.reorder_by_workload();

    assert!(!idx.is_reordered(), "无访问记录不应标记 reordered");
}

/// 有访问记录时 reorder：更新权重、降序排序、同步 exact_map、置 reordered。
#[test]
fn walden_reorder_with_access_sorts_and_flags() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);
    // 偏斜访问：key 1.0 最热
    for _ in 0..5 {
        idx.lookup(1.0);
    }
    idx.lookup(2.0);

    idx.reorder_by_workload();

    assert!(idx.is_reordered());
    // reorder 后仍能正确查询（exact_map 权重已同步）
    assert_eq!(idx.lookup(1.0), (0, false));
}

// ── hot_key_count / total_lookups ──────────────────────────────

/// 偏斜访问下 hot_key_count == 高于均值的键数。
#[test]
fn walden_hot_key_count_skewed_access() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);
    for _ in 0..5 {
        idx.lookup(1.0); // count 5
    }
    idx.lookup(2.0); // count 1

    // avg = 6 / 2 = 3；仅 key 1.0 (5 > 3) 为热点
    assert_eq!(idx.hot_key_count(), 1);
}

/// 无访问时 hot_key_count == 0。
#[test]
fn walden_hot_key_count_zero_without_access() {
    let idx = WaldenIndex::new(8);

    assert_eq!(idx.hot_key_count(), 0);
}

/// total_lookups 随每次调用累计。
#[test]
fn walden_total_lookups_accumulates() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    idx.lookup(1.0);
    idx.lookup(1.0);
    idx.lookup(2.0);

    assert_eq!(idx.total_lookups(), 3);
}

// ── proptest 不变量 ────────────────────────────────────────────

proptest! {
    /// 不变量：lookup 的 (pos, needs_search) 对同一键确定（不计内部计数状态）。
    #[test]
    fn prop_lookup_deterministic(
        positions in proptest::collection::vec(0u64..5000, 1..40)
    ) {
        let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
        let mut idx = WaldenIndex::new(8);
        idx.train(&keys, &positions);

        for k in 0..positions.len() {
            let a = idx.lookup(k as f64);
            let b = idx.lookup(k as f64);
            prop_assert_eq!(a.0, b.0);
            prop_assert_eq!(a.1, b.1);
        }
    }

    /// 不变量：total_lookups 恒等于 lookup 调用总次数（含重复键）。
    #[test]
    fn prop_total_lookups_equals_calls(
        positions in proptest::collection::vec(0u64..5000, 1..30),
        extra in 0u32..15
    ) {
        let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
        let mut idx = WaldenIndex::new(8);
        idx.train(&keys, &positions);

        let mut calls = 0;
        for _ in 0..2 {
            for &k in &keys {
                idx.lookup(k);
                calls += 1;
            }
        }
        for j in 0..extra {
            idx.lookup(1_000_000.0 + j as f64);
            calls += 1;
        }

        prop_assert_eq!(idx.total_lookups(), calls);
    }

    /// 不变量：hot_key_count ≤ access_count 中不同键数。
    #[test]
    fn prop_hot_key_count_bounded(
        positions in proptest::collection::vec(0u64..5000, 2..30),
        repeats in 1u32..6
    ) {
        let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
        let mut idx = WaldenIndex::new(8);
        idx.train(&keys, &positions);
        for _ in 0..repeats {
            for &k in &keys {
                idx.lookup(k);
            }
        }

        prop_assert!(idx.hot_key_count() <= keys.len());
    }
}
