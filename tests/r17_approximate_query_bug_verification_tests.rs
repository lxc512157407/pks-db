// approximate_query 随 approx-query feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "approx-query")]
//! ROUND-17 深度 Bug 猎杀：approximate_query/aggregation.rs
//!
//! 不变量视角（覆盖率测试会「祝福」bug 根因）：近似 SUM 的点估计在全量采样
//! （sample_size >= total）下必须退化为精确 SUM（SQL 语义忽略 NULL/缺失行）。
//! 现状 bug：`estimate = (sample_sum / count) * total` 用「样本中含字段的数量」
//! count 作分母，当部分样本行缺字段/非数值（count < sample_size）时系统性高估。
//! 全量采样下应等于精确 SUM，bug 实现给出 N/count 倍。
//!
//! 遵循铁律 17：AAA + 精确断言；铁律 9：真修；铁律 12：禁止假修。

use pks_db::storage::approximate_query::{ApproxParams, approx_sum};
use serde_json::{Value, json};

/// 构造强制全量采样的参数（max_sample_size >= total → sample_size == total，
/// 采样退化为普查，估计必须等于精确值，确定性无随机）。
fn full_census_params() -> ApproxParams {
    ApproxParams {
        max_sample_size: 10_000,
        ..Default::default()
    }
}

#[test]
fn approx_sum_full_census_all_present_equals_exact_sum() {
    // 全量采样 + 所有行都有数值字段 → 估计必须等于精确 SUM（健全性基准）。
    let data: Vec<Value> = (0..10).map(|i| json!({"v": i})).collect();
    let r = approx_sum(&data, "v", &full_census_params());
    let exact: f64 = (0..10).map(|i| i as f64).sum();
    assert_eq!(r.estimate, exact, "全量普查全字段时 SUM 估计必须等于精确值");
}

#[test]
fn approx_sum_full_census_with_null_equals_exact_sum() {
    // SQL SUM 忽略 NULL：精确 SUM = 10 + 20 = 30（null 行贡献 0）。
    // bug 现状：count=2, estimate=(30/2)*4=60（2 倍高估）。
    let data = vec![
        json!({"v": 10}),
        json!({"v": Value::Null}),
        json!({"v": 20}),
        json!({"v": Value::Null}),
    ];
    let r = approx_sum(&data, "v", &full_census_params());
    assert_eq!(
        r.estimate, 30.0,
        "全量普查含 NULL 时 SUM 必须等于精确值 30（忽略 NULL）"
    );
}

#[test]
fn approx_sum_full_census_with_missing_field_equals_exact_sum() {
    // 部分行完全缺失该字段 → SQL SUM 忽略：精确 = 10+20 = 30。
    // bug 现状：count=2, total=4 → estimate=60。
    let data = vec![
        json!({"v": 10}),
        json!({"other": 5}),
        json!({"v": 20}),
        json!({"other": 7}),
    ];
    let r = approx_sum(&data, "v", &full_census_params());
    assert_eq!(
        r.estimate, 30.0,
        "全量普查含缺失字段时 SUM 必须等于精确值 30"
    );
}

#[test]
fn approx_sum_full_census_mixed_numeric_and_non_numeric_equals_exact_sum() {
    // 混合数值/字符串 → 非数值跳过：精确 = 10 + 30 = 40。
    // bug 现状：count=2, total=3 → estimate=60。
    let data = vec![json!({"v": 10}), json!({"v": "text"}), json!({"v": 30})];
    let r = approx_sum(&data, "v", &full_census_params());
    assert_eq!(
        r.estimate, 40.0,
        "全量普查混合类型时 SUM 必须等于精确值 40（跳过非数值）"
    );
}

#[test]
fn approx_sum_full_census_half_missing_not_inflated() {
    // 100 行，50 行 v=2，50 行缺失 → 精确 SUM = 100。
    // bug 现状：count=50, total=100 → estimate=(100/50)*100=200（2 倍高估）。
    let mut data: Vec<Value> = Vec::new();
    for _ in 0..50 {
        data.push(json!({"v": 2}));
    }
    for _ in 0..50 {
        data.push(json!({"other": 1}));
    }
    let r = approx_sum(&data, "v", &full_census_params());
    assert_eq!(
        r.estimate, 100.0,
        "全量普查半数缺失时 SUM 必须等于精确值 100，不得因 count<sample_size 被抬高"
    );
}

#[test]
fn approx_sum_full_census_negative_values_equals_exact_sum() {
    // 含负数 + 缺失：精确 = 100 + (-50) = 50。
    let data = vec![json!({"v": 100}), json!({"x": 1}), json!({"v": -50})];
    let r = approx_sum(&data, "v", &full_census_params());
    assert_eq!(
        r.estimate, 50.0,
        "全量普查含负数与缺失时 SUM 必须等于精确值 50"
    );
}
