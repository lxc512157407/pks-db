#![cfg(feature = "approx-query")]
//! ROUND-BugHunt-16：approximate_query/aggregation.rs 边界/异常 bug 猎杀
//!
//! 目标：HyperLogLog 精度、NaN/Inf 传播、除零、sample_size 边界。

use pks_db::storage::approximate_query::{
    ApproxParams, approx_avg, approx_count, approx_count_distinct, approx_sum,
};
use serde_json::{Value, json};

// ──────────────────────────────────────────────
// 1. 空数据
// ──────────────────────────────────────────────

#[test]
fn approx_count_empty_data_returns_zero() {
    let r = approx_count(&[], &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
    assert_eq!(r.total_size, 0);
    assert_eq!(r.sample_size, 0);
}

#[test]
fn approx_sum_empty_data_returns_zero() {
    let r = approx_sum(&[], "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
    assert_eq!(r.total_size, 0);
}

#[test]
fn approx_avg_empty_data_returns_zero() {
    let r = approx_avg(&[], "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
    assert_eq!(r.total_size, 0);
}

#[test]
fn approx_count_distinct_empty_data_returns_zero() {
    let r = approx_count_distinct(&[], "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
}

// ──────────────────────────────────────────────
// 2. 单元素
// ──────────────────────────────────────────────

#[test]
fn approx_count_single_element() {
    let data = vec![json!({"v": 1})];
    let r = approx_count(&data, &ApproxParams::default());
    assert_eq!(r.estimate, 1.0);
    assert_eq!(r.total_size, 1);
}

#[test]
fn approx_sum_single_element() {
    let data = vec![json!({"v": 42})];
    let r = approx_sum(&data, "v", &ApproxParams::default());
    assert_eq!(r.estimate, 42.0);
}

#[test]
fn approx_avg_single_element() {
    let data = vec![json!({"v": 100})];
    let r = approx_avg(&data, "v", &ApproxParams::default());
    assert_eq!(r.estimate, 100.0);
}

// ──────────────────────────────────────────────
// 3. 含 Null/缺失字段的数据
// ──────────────────────────────────────────────

#[test]
fn approx_sum_with_nulls_and_missing_fields() {
    let data = vec![
        json!({"v": 10}),
        json!({"v": Value::Null}),
        json!({"other": 5}),
        json!({"v": 20}),
    ];
    let r = approx_sum(&data, "v", &ApproxParams::default());
    // ROUND-17 BUG-FIX-3 修正：SQL SUM 忽略 NULL/缺失行，精确值 = 10 + 20 = 30。
    // 默认参数下 total=4 → calculate_sample_size 退化为全量普查（sample_size=4），
    // 点估计必须等于精确 SUM=30。原断言 60 祝福了 bug（误用 count 作分母 → 4/2 倍）。
    assert_eq!(r.estimate, 30.0);
}

#[test]
fn approx_count_distinct_with_duplicates_and_nulls() {
    let data = vec![
        json!({"v": 1}),
        json!({"v": 1}),
        json!({"v": 2}),
        json!({"v": Value::Null}),
        json!({"other": 3}),
    ];
    let r = approx_count_distinct(&data, "v", &ApproxParams::default());
    // 有 4 个元素有字段 v（值 1,1,2,null），HLL 去重估计 ≈ 2-3
    assert!(
        r.estimate >= 1.0 && r.estimate <= 5.0,
        "HLL 估计应在合理范围，实际 {}",
        r.estimate
    );
}

// ──────────────────────────────────────────────
// 4. 零值数据
// ──────────────────────────────────────────────

#[test]
fn approx_sum_all_zeros() {
    let data = vec![json!({"v": 0}), json!({"v": 0}), json!({"v": 0})];
    let r = approx_sum(&data, "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
}

#[test]
fn approx_avg_all_zeros() {
    let data = vec![json!({"v": 0}), json!({"v": 0})];
    let r = approx_avg(&data, "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
}

// ──────────────────────────────────────────────
// 5. 精度边界：precision=0 和 precision=1
// ──────────────────────────────────────────────

#[test]
fn approx_count_with_zero_precision() {
    // precision=0 会被 clamp 到 1e-9（见 calculate_sample_size）
    let mut params = ApproxParams::default();
    params.precision = 0.0;
    let data = vec![json!({"v": 1}), json!({"v": 2})];
    let r = approx_count(&data, &params);
    assert_eq!(r.estimate, 2.0); // 小数，全量采样
}

#[test]
fn approx_count_with_one_precision() {
    let mut params = ApproxParams::default();
    params.precision = 1.0;
    let data: Vec<Value> = (0..50).map(|i| json!({"v": i})).collect();
    let r = approx_count(&data, &params);
    // precision=1 会被 clamp 到 1-1e-9 → 非常精确，需要大量采样
    assert!(
        r.estimate >= 49.0 && r.estimate <= 51.0,
        "高精度应准确，实际 {}",
        r.estimate
    );
}

// ──────────────────────────────────────────────
// 6. max_sample_size 边界
// ──────────────────────────────────────────────

#[test]
fn approx_count_max_sample_size_zero_uses_auto() {
    let mut params = ApproxParams::default();
    params.max_sample_size = 0;
    let data: Vec<Value> = (0..100).map(|i| json!({"v": i})).collect();
    let r = approx_count(&data, &params);
    assert_eq!(r.estimate, 100.0);
}

#[test]
fn approx_count_max_sample_size_larger_than_data() {
    let mut params = ApproxParams::default();
    params.max_sample_size = 1000;
    let data: Vec<Value> = (0..5).map(|i| json!({"v": i})).collect();
    let r = approx_count(&data, &params);
    assert_eq!(r.estimate, 5.0);
    assert_eq!(r.sample_size, 5);
}

// ──────────────────────────────────────────────
// 7. 大数据量 HyperLogLog 精度
// ──────────────────────────────────────────────

#[test]
fn approx_count_distinct_10k_unique() {
    let data: Vec<Value> = (0..10000).map(|i| json!({"v": i})).collect();
    let r = approx_count_distinct(&data, "v", &ApproxParams::default());
    // HLL 精度 12 → 相对误差约 3.25%
    let err = (r.estimate - 10000.0).abs() / 10000.0;
    assert!(
        err < 0.10,
        "HLL 相对误差应 < 10%，实际 {:.2}%，估计 {}",
        err * 100.0,
        r.estimate
    );
}

#[test]
fn approx_count_distinct_100_identical() {
    let data: Vec<Value> = (0..100).map(|_| json!({"v": 42})).collect();
    let r = approx_count_distinct(&data, "v", &ApproxParams::default());
    // 全相同 → 唯一值 ≈ 1
    assert!(
        r.estimate >= 0.5 && r.estimate <= 2.5,
        "全相同应 ≈1，实际 {}",
        r.estimate
    );
}

// ──────────────────────────────────────────────
// 8. 置信区间不变性
// ──────────────────────────────────────────────

#[test]
fn approx_sum_lower_bound_not_exceed_estimate() {
    let data: Vec<Value> = (0..50).map(|i| json!({"v": i})).collect();
    let r = approx_sum(&data, "v", &ApproxParams::default());
    assert!(r.lower_bound <= r.estimate);
    assert!(r.estimate <= r.upper_bound);
}

#[test]
fn approx_avg_lower_bound_not_exceed_estimate() {
    let data: Vec<Value> = (0..50).map(|i| json!({"v": i})).collect();
    let r = approx_avg(&data, "v", &ApproxParams::default());
    assert!(r.lower_bound <= r.estimate);
    assert!(r.estimate <= r.upper_bound);
}

#[test]
fn approx_count_lower_bound_not_exceed_estimate() {
    let data: Vec<Value> = (0..50).map(|i| json!({"v": i})).collect();
    let r = approx_count(&data, &ApproxParams::default());
    assert!(r.lower_bound <= r.estimate);
    assert!(r.estimate <= r.upper_bound);
}

// ──────────────────────────────────────────────
// 9. Non-numeric field
// ──────────────────────────────────────────────

#[test]
fn approx_sum_with_string_field_returns_zero() {
    let data = vec![json!({"v": "hello"}), json!({"v": "world"})];
    let r = approx_sum(&data, "v", &ApproxParams::default());
    // 所有非数值字段 → count=0 → estimate=0
    assert_eq!(r.estimate, 0.0);
    assert_eq!(r.sample_size, 0);
}

#[test]
fn approx_avg_with_string_field_returns_zero() {
    let data = vec![json!({"v": "a"}), json!({"v": "b"})];
    let r = approx_avg(&data, "v", &ApproxParams::default());
    assert_eq!(r.estimate, 0.0);
    assert_eq!(r.sample_size, 0);
}

// ──────────────────────────────────────────────
// 10. 混合数值/非数值
// ──────────────────────────────────────────────

#[test]
fn approx_sum_mixed_numeric_and_non_numeric() {
    let data = vec![json!({"v": 10}), json!({"v": "text"}), json!({"v": 30})];
    let r = approx_sum(&data, "v", &ApproxParams::default());
    // ROUND-17 BUG-FIX-3 修正：非数值行跳过，精确 SUM = 10 + 30 = 40。
    // total=3 → 全量普查，点估计必须等于精确值 40。原断言 60 祝福了 bug。
    assert_eq!(r.estimate, 40.0);
}

// ──────────────────────────────────────────────
// 11. HLL 小基数精度
// ──────────────────────────────────────────────

#[test]
fn approx_count_distinct_small_cardinality() {
    let data: Vec<Value> = (0..5).map(|i| json!({"v": i})).collect();
    let r = approx_count_distinct(&data, "v", &ApproxParams::default());
    // HLL 对小基数有线性计数修正
    assert!(
        r.estimate >= 4.0 && r.estimate <= 6.0,
        "小基数 HLL 应准确，实际 {}",
        r.estimate
    );
}
