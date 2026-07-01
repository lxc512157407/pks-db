//! Aeris Filter 边界/异常驱动测试 — ROUND-BugHunt-05
//!
//! 目标：测出 aeris_filter.rs 的大值 i64→f64 精度丢失 + query_range 边界 bug。
//! 核心不变量：query_range 对大 i64 key 不应 panic，预测块索引应合理。

use pks_db::storage::aeris_filter::AerisFilter;
use std::panic::{catch_unwind, AssertUnwindSafe};

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·i64→f64 精度丢失）：train 中大值 as f64
// ══════════════════════════════════════════════════════════════

/// train 中 `block_mins[i] as f64 + block_maxs[i] as f64`，
/// 当 i64 值超过 2^53 时 as f64 丢失精度，导致中点计算错误。
///
/// 不变量：大值 block_mins/maxs 不应导致 train panic。
#[test]
fn bughunt05_train_large_i64_values_no_panic() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = AerisFilter::build(
            vec![i64::MAX - 10, i64::MAX - 5],
            vec![i64::MAX - 5, i64::MAX],
        );
    }));

    assert!(
        result.is_ok(),
        "大 i64 值 train 不应 panic：{:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·query_range 大值预测溢出）
// ══════════════════════════════════════════════════════════════

/// query_range 中 `seg.k * low as f64 + seg.b`，
/// low = i64::MAX 时 as f64 已丢精度，乘以 k 后 `as i64` 可能溢出饱和。
///
/// 不变量：大值 query_range 不应 panic。
#[test]
fn bughunt05_query_range_large_values_no_panic() {
    let filter = AerisFilter::build(
        vec![0, 100, 200],
        vec![100, 200, 300],
    );

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = filter.query_range(i64::MAX - 10, i64::MAX);
    }));

    assert!(
        result.is_ok(),
        "大值 query_range 不应 panic：{:?}",
        result.err()
    );
}

/// query_range 中 low = i64::MIN 同样应安全。
#[test]
fn bughunt05_query_range_min_i64_no_panic() {
    let filter = AerisFilter::build(
        vec![0, 100, 200],
        vec![100, 200, 300],
    );

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = filter.query_range(i64::MIN, i64::MIN + 10);
    }));

    assert!(
        result.is_ok(),
        "i64::MIN query_range 不应 panic：{:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·反转范围）
// ══════════════════════════════════════════════════════════════

/// query_range 在 low > high 时应返回空。
#[test]
fn bughunt05_query_range_inverted_returns_empty() {
    let filter = AerisFilter::build(
        vec![0, 100],
        vec![100, 200],
    );

    let result = filter.query_range(200, 50);
    assert!(
        result.is_empty(),
        "反转范围 (low > high) 应返回空"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空 filter）
// ══════════════════════════════════════════════════════════════

/// 空 filter 的 query_range 返回空块列表。
#[test]
fn bughunt05_empty_filter_query_range() {
    let filter = AerisFilter::new();
    let result = filter.query_range(0, 100);
    assert!(result.is_empty(), "空 filter 应返回空");
}

/// 空 filter 的 query_point 返回空。
#[test]
fn bughunt05_empty_filter_query_point() {
    let filter = AerisFilter::new();
    let result = filter.query_point(42);
    assert!(result.is_empty(), "空 filter query_point 应返回空");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·单块 filter）
// ══════════════════════════════════════════════════════════════

/// 单块 filter 的 query_range 命中时返回 [0]。
#[test]
fn bughunt05_single_block_filter_hit() {
    let filter = AerisFilter::build(vec![10], vec![50]);

    let result = filter.query_range(20, 30);
    assert!(result.contains(&0), "单块 filter 命中应返回 [0]");
}

/// 单块 filter 的 query_range 未命中返回空。
#[test]
fn bughunt05_single_block_filter_miss() {
    let filter = AerisFilter::build(vec![10], vec![50]);

    let result = filter.query_range(100, 200);
    assert!(result.is_empty(), "单块 filter 未命中应返回空");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 多块 filter 正常范围查询。
#[test]
fn bughunt05_multi_block_range_query() {
    let filter = AerisFilter::build(
        vec![0, 100, 200, 300],
        vec![100, 200, 300, 400],
    );

    let result = filter.query_range(50, 250);
    assert!(!result.is_empty(), "50-250 应命中至少一个块");
}

/// add_block 增量更新后查询仍正确。
#[test]
fn bughunt05_add_block_incremental() {
    let mut filter = AerisFilter::new();
    filter.add_block(0, 100);
    filter.add_block(100, 200);

    let result = filter.query_range(50, 150);
    assert!(!result.is_empty(), "增量添加块后查询应命中");
}

/// num_blocks 返回正确值。
#[test]
fn bughunt05_num_blocks() {
    let filter = AerisFilter::build(
        vec![0, 100, 200],
        vec![100, 200, 300],
    );
    assert_eq!(filter.num_blocks(), 3);
}

/// query_point 等价于 query_range(key, key)。
#[test]
fn bughunt05_query_point_equivalent() {
    let filter = AerisFilter::build(
        vec![0, 100, 200],
        vec![100, 200, 300],
    );

    let point_result = filter.query_point(150);
    let range_result = filter.query_range(150, 150);
    assert_eq!(
        point_result, range_result,
        "query_point(k) 应等价于 query_range(k, k)"
    );
}
