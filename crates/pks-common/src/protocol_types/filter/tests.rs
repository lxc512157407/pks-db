//! filter 模块单元测试（自 filter.rs 内嵌 mod tests 平移，第十六拆）。

use super::parser::build_simple_op;
use super::*;
use serde_json::json;
/// L261 可达性验证：build_simple_op 收到未知 key 时 fallback 为 Eq(value)。
#[test]
fn build_simple_op_unknown_key_falls_back_to_eq() {
    let val = json!("payload");
    let op = build_simple_op("$unknown_future_op", &val);
    match op {
        FilterOp::Eq(ref v) => assert_eq!(v.as_str().unwrap(), "payload"),
        other => panic!("expected Eq(payload), got {:?}", other),
    }
}

// ── SLT commute 实锤回归（2026-09-04）：多算子不再「取第一个」丢条件 ──

#[test]
fn multi_op_gte_lt_parses_to_allof() {
    // {"$gte":36,"$lt":48} 不在 Between 白名单 → AllOf（两条件都生效）
    let filter = json!({"$gte": 36, "$lt": 48});
    let op = parse_filter("col3", &filter);
    match &op {
        FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
        other => panic!("expected AllOf, got {:?}", other),
    }
    // eval 语义：38 命中、36 命中、35 不命中、48 不命中
    use crate::backend_utils::eval_filter_op;
    use crate::value::CompactValue;
    let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
    assert!(eval(38.0) && eval(36.0));
    assert!(!eval(35.0) && !eval(48.0));
}

#[test]
fn multi_op_gt_gte_parses_to_allof() {
    let filter = json!({"$gt": 57, "$gte": 86});
    let op = parse_filter("col3", &filter);
    match &op {
        FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
        other => panic!("expected AllOf, got {:?}", other),
    }
    use crate::backend_utils::eval_filter_op;
    use crate::value::CompactValue;
    let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
    assert!(eval(86.0));
    assert!(!eval(68.0) && !eval(57.0)); // 68 只满足 $gt:57 不满足 $gte:86
}

#[test]
fn multi_op_gte_lte_still_between() {
    // 白名单组合继续走 Between（zone map 裁剪路径可消费）
    let filter = json!({"$gte": 36, "$lte": 48});
    let op = parse_filter("col3", &filter);
    assert!(matches!(op, FilterOp::Between(36.0, 48.0)));
}

#[test]
fn triple_op_gt_gte_lte_not_collapsed_to_between() {
    // 🔴 回归（SLT index/between/10 实锤）：`$gt:99 + $gte:0 + $lte:90`
    // 此前只要含 gte+lte 就合并 Between(0,90)——多余的 $gt:99 被静默丢弃，
    // 矛盾范围 `col0 > 99 AND col0 <= 90` 错误返回 9 行。修复后恰好互补对
    // 才合并，三算子走 AllOf 精确求值。
    let filter = json!({"$gt": 99, "$gte": 0, "$lte": 90});
    let op = parse_filter("col0", &filter);
    match &op {
        FilterOp::AllOf(ops) => assert_eq!(ops.len(), 3),
        FilterOp::Between(..) => panic!("三算子不得折叠成 Between（丢 $gt）"),
        other => panic!("expected AllOf, got {:?}", other),
    }
    use crate::backend_utils::eval_filter_op;
    use crate::value::CompactValue;
    let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
    // 99<x<=90 恒假；单独看每段都有值满足，但 AND 全空
    assert!(!eval(50.0) && !eval(95.0) && !eval(100.0));
}

#[test]
fn multi_op_gt_lt_open_interval_not_approximated() {
    // 🔴 回归：双开区间不再被近似成闭区间 Between（浮点列边界值会被错误包含）。
    // `x > 0.42 AND x < 24.93`：0.42 与 24.93 本身都不满足谓词。
    let filter = json!({"$gt": 0.42, "$lt": 24.93});
    let op = parse_filter("col1", &filter);
    match &op {
        FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
        other => panic!("expected AllOf, got {:?}", other),
    }
    use crate::backend_utils::eval_filter_op;
    use crate::value::CompactValue;
    let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
    assert!(eval(1.0) && eval(24.92));
    assert!(!eval(0.42) && !eval(24.93), "开区间边界值必须排除");
}

// ── v5.0: 空间谓词解析测试 ──

#[test]
fn parse_within_correct_bbox() {
    let filter = json!({"$within": [116.3, 39.8, 116.5, 40.0]});
    let op = parse_filter("location", &filter);
    match op {
        FilterOp::Within(x0, y0, x1, y1) => {
            assert!((x0 - 116.3).abs() < 1e-9);
            assert!((y0 - 39.8).abs() < 1e-9);
            assert!((x1 - 116.5).abs() < 1e-9);
            assert!((y1 - 40.0).abs() < 1e-9);
        }
        other => panic!("expected Within, got {:?}", other),
    }
}

#[test]
fn parse_intersects_correct_bbox() {
    let filter = json!({"$intersects": [0.0, 0.0, 10.0, 10.0]});
    let op = parse_filter("rect_col", &filter);
    assert!(matches!(op, FilterOp::Intersects(0.0, 0.0, 10.0, 10.0)));
}

#[test]
fn parse_near_with_k() {
    let filter = json!({"$near": [116.4, 39.9, 5]});
    let op = parse_filter("location", &filter);
    match op {
        FilterOp::Near(x, y, k) => {
            assert!((x - 116.4).abs() < 1e-9);
            assert!((y - 39.9).abs() < 1e-9);
            assert_eq!(k, 5);
        }
        other => panic!("expected Near, got {:?}", other),
    }
}

#[test]
fn parse_near_default_k_is_10() {
    let filter = json!({"$near": [1.0, 2.0]});
    let op = parse_filter("location", &filter);
    match op {
        FilterOp::Near(_, _, k) => assert_eq!(k, 10),
        other => panic!("expected Near, got {:?}", other),
    }
}

#[test]
fn parse_within_wrong_arg_count_degrades() {
    let filter = json!({"$within": [1.0, 2.0, 3.0]});
    let op = parse_filter("loc", &filter);
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null()),
        other => panic!("expected Eq(Null), got {:?}", other),
    }
}

#[test]
fn parse_near_non_numeric_degrades() {
    let filter = json!({"$near": ["abc", 2.0]});
    let op = parse_filter("loc", &filter);
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null()),
        other => panic!("expected Eq(Null), got {:?}", other),
    }
}

// 🔴 跨类别多算子 AND（SLT in/1000 L3315 族）：$gt+$in 不得丢 $in
#[test]
fn cross_category_gt_in_composes_allof() {
    let filter = serde_json::json!({"$gt": 4217, "$in": [6458, 5873, 5432, 1148]});
    let op = parse_filter("col3", &filter);
    match &op {
        FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2, "gt+in 双算子: {ops:?}"),
        other => panic!("expected AllOf, got {other:?}"),
    }
    // 语义：6458 命中（>4217 ∧ in）；1148 不命中（<4217）；9999 不命中（>4217 但不在 in）
    use crate::backend_utils::eval_filter_op;
    use crate::value::CompactValue;
    let eval = |n| eval_filter_op(&CompactValue::I64(n), &op);
    assert!(eval(6458));
    assert!(!eval(1148));
    assert!(!eval(9999));
}
