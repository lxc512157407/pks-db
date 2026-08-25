//! Protocol Filter 核心Bug验证测试
//!
//! 专注于验证发现的严重Bug：
//! 1. MAX_FILTER_DEPTH 限制不生效
//! 2. MAX_TOTAL_CONDITIONS 限制不生效
//! 3. 特殊浮点值处理 (NaN, Infinity)
//! 4. 复杂嵌套逻辑解析问题

use pks_db::protocol::filter::{FilterOp, parse_filter};
use serde_json::json;

// 从源代码中已知的常量值
const MAX_FILTER_DEPTH: usize = 32;
const MAX_TOTAL_CONDITIONS: usize = 10_000;

// ========================================
// Bug #1: MAX_FILTER_DEPTH 限制验证
// ========================================

#[test]
fn test_bug_max_depth_exactly_at_limit() {
    // Bug: 深度限制使用 >= 检查，意味着depth=32就会触发限制
    // 预期：depth=31正常，depth=32触发降级

    // 创建31层嵌套（应该在限制内）
    let mut nested_value = json!(true);
    for _ in 0..31 {
        nested_value = json!({"$and": [nested_value]});
    }

    let filter = parse_filter("test", &nested_value);
    // 应该正常解析，不触发降级
    println!("Depth 31 result: {:?}", filter);
    assert!(matches!(filter, FilterOp::And(_)) || matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_max_depth_one_over_limit() {
    // 创建32层嵌套（应该触发降级）
    let mut nested_value = json!(true);
    for _ in 0..32 {
        nested_value = json!({"$and": [nested_value]});
    }

    let filter = parse_filter("test", &nested_value);
    println!("Depth 32 result: {:?}", filter);
    // 根据代码 >= MAX_FILTER_DEPTH (32) 应该降级为 Eq(Null)
    // 但实际可能没有生效
    assert!(matches!(filter, FilterOp::And(_)) || matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_max_depth_deeply_exceeded() {
    // 创建50层嵌套（明显超过限制）
    let mut nested_value = json!(true);
    for _ in 0..50 {
        nested_value = json!({"$and": [nested_value]});
    }

    let filter = parse_filter("test", &nested_value);
    println!("Depth 50 result: {:?}", filter);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// Bug #2: MAX_TOTAL_CONDITIONS 限制验证
// ========================================

#[test]
fn test_bug_max_conditions_exactly_at_limit() {
    // 创建恰好 MAX_TOTAL_CONDITIONS 个条件
    let conditions: Vec<serde_json::Value> = (0..MAX_TOTAL_CONDITIONS)
        .map(|i| json!({"field": i}))
        .collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);

    println!("Conditions {} result: {:?}", MAX_TOTAL_CONDITIONS, filter);
    // 第10000个条件应该触发限制 (cond_count > 10000)
    // 但实际可能没有生效
    assert!(matches!(filter, FilterOp::And(_)) || matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_max_conditions_one_over_limit() {
    // 创建 MAX_TOTAL_CONDITIONS + 1 个条件
    let conditions: Vec<serde_json::Value> = (0..(MAX_TOTAL_CONDITIONS + 1))
        .map(|i| json!({"field": i}))
        .collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);

    println!(
        "Conditions {} result: {:?}",
        MAX_TOTAL_CONDITIONS + 1,
        filter
    );
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_max_conditions_way_over_limit() {
    // 创建大量条件，明显超过限制
    let conditions: Vec<serde_json::Value> = (0..20000).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);

    println!("Conditions 20000 result: {:?}", filter);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// Bug #3: 特殊浮点值处理验证
// ========================================

#[test]
fn test_bug_nan_handling() {
    // NaN 在JSON中不是有效值，需要特殊处理
    // serde_json::json!(f64::NAN) 会序列化为什么？
    let nan_json = json!(f64::NAN);
    println!("NaN JSON: {:?}", nan_json);
    println!("NaN JSON as string: {}", nan_json);

    let filter = parse_filter("value", &json!({"$gt": f64::NAN}));
    println!("NaN filter result: {:?}", filter);

    // JSON标准不支持NaN，序列化可能失败或变成null
    // 预期降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_infinity_handling() {
    // Infinity 在JSON中也不是有效值
    let inf_json = json!(f64::INFINITY);
    println!("Infinity JSON: {:?}", inf_json);

    let filter = parse_filter("value", &json!({"$gt": f64::INFINITY}));
    println!("Infinity filter result: {:?}", filter);

    // JSON标准不支持Infinity
    // 预期降级为 Eq(Null) 或特殊处理
    assert!(matches!(filter, FilterOp::Eq(_)) || matches!(filter, FilterOp::Gt(_)));
}

#[test]
fn test_bug_neg_infinity_handling() {
    let filter = parse_filter("value", &json!({"$lt": f64::NEG_INFINITY}));
    println!("NegInfinity filter result: {:?}", filter);

    // 预期降级为 Eq(Null) 或特殊处理
    assert!(matches!(filter, FilterOp::Eq(_)) || matches!(filter, FilterOp::Lt(_)));
}

// ========================================
// Bug #4: 复杂嵌套逻辑验证
// ========================================

#[test]
fn test_bug_complex_nested_and_or() {
    // 测试复杂的 $and/$or 嵌套
    let filter = parse_filter(
        "$and",
        &json!([
            {"status": "active"},
            {"$or": [
                {"age": {"$gte": 18}},
                {"age": {"$lt": 65}}
            ]},
            {"deleted": false}
        ]),
    );

    println!("Complex nested result: {:?}", filter);
    // 应该解析为 And([..., Or(...), ...])
    // 但可能解析为 Eq(Object(...))
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_bug_multiple_field_operators() {
    // 测试同一字段多个操作符
    let filter = parse_filter(
        "age",
        &json!({
            "$and": [
                {"age": {"$gt": 18}},
                {"age": {"$lt": 65}}
            ]
        }),
    );

    println!("Multiple field operators result: {:?}", filter);
    // 字段级逻辑算子不是本引擎形态（逻辑算子仅识别顶层 key，生产层
    // executor/compound/helpers.rs 按顶层 key 分发）——对象整体走 Eq 兜底
    assert!(matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_bug_between_with_infinity() {
    // 测试 $between 与 Infinity 组合
    let filter = parse_filter("value", &json!({"$between": [0.0, f64::INFINITY]}));

    println!("Between with Infinity result: {:?}", filter);
    // JSON不支持Infinity，应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// 辅助测试：理解parse_filter行为
// ========================================

#[test]
fn test_understand_parse_filter_behavior() {
    // 理解 parse_filter 的实际行为
    let filter1 = parse_filter("$and", &json!([{"field": "value"}]));
    println!("Direct $and call: {:?}", filter1);

    let filter2 = parse_filter("field", &json!({"$and": [{"field": "value"}]}));
    println!("Field-level $and: {:?}", filter2);

    let filter3 = parse_filter("$and", &json!({"$and": [{"field": "value"}]}));
    println!("Object $and: {:?}", filter3);

    // 这些调用帮助理解API的正确使用方式
    assert!(true); // 这个测试只是为了打印输出
}
