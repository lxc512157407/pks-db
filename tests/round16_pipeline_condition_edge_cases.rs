//! Pipeline 条件评估边界测试 - 寻找更多 bug

use serde_json::json;
use std::collections::HashMap;

use pks_db::storage::pipeline_condition::WhenCondition;

// ============================================================================
// Bug #3: isEmpty 对 NaN 的处理
// ============================================================================

/// isEmpty 对 NaN 的处理
/// NaN 被 serde_json 序列化为 null，所以 isEmpty 返回 true
/// 这是一个设计决策：NaN 在 JSON 中不是有效值，被当作 null 处理
#[test]
fn test_isempty_nan_handling() {
    let mut ctx = HashMap::new();
    // NaN 被序列化为 null
    ctx.insert("step1".to_string(), json!({"score": std::f64::NAN}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "score",
            "operator": "isEmpty"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // NaN 被序列化为 null，isEmpty 对 null 返回 true
    assert_eq!(result, true, "NaN 被序列化为 null，isEmpty 返回 true");
}

// ============================================================================
// Bug #4: isEmpty 对负数的处理
// ============================================================================

/// Bug: isEmpty 对负数的处理
/// 负数不是 "空"，但当前实现只检查 0
#[test]
fn bug_isempty_negative_number() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"count": -1}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "count",
            "operator": "isEmpty"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // -1 不是 0，所以 isEmpty 应该返回 false
    assert_eq!(result, false, "负数不应该被认为是空");
}

// ============================================================================
// Bug #5: isEmpty 对浮点数 0.0 的处理
// ============================================================================

/// Bug: isEmpty 对浮点数 0.0 的处理
#[test]
fn bug_isempty_float_zero() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"score": 0.0}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "score",
            "operator": "isEmpty"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // 0.0 应该被认为是空
    assert_eq!(result, true, "0.0 应该被认为是空");
}

// ============================================================================
// Bug #6: contains 对数组的处理
// ============================================================================

/// Bug: contains 运算符只支持字符串，不支持数组
#[test]
fn bug_contains_array_not_supported() {
    let mut ctx = HashMap::new();
    ctx.insert(
        "step1".to_string(),
        json!({"tags": ["rust", "python", "go"]}),
    );

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "tags",
            "operator": "contains",
            "value": "rust"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // 当前实现：只检查字符串包含，数组会返回 false
    // 这可能是一个设计限制，但也可能是一个 bug
    assert_eq!(result, false, "当前实现不支持数组 contains");
}

// ============================================================================
// Bug #7: notEquals 对 null 的处理
// ============================================================================

/// Bug: notEquals 对 null 的处理
/// 当字段不存在时，notEquals 应该返回 true 还是 false？
#[test]
fn bug_not_equals_null_handling() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"name": "alice"}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "nonexistent",
            "operator": "notEquals",
            "value": "test"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // 字段不存在时，actual 是 None
    // notEquals 的实现：expected.is_none_or(|e| actual.as_ref() != Some(e))
    // 当 expected 是 "test" 时，actual.as_ref() != Some("test")
    // None != Some("test") 为 true
    // 所以应该返回 true
    assert_eq!(result, true, "不存在的字段 notEquals 应该返回 true");
}

// ============================================================================
// Bug #8: equals 对 null 值的处理
// ============================================================================

/// Bug: equals 对 null 值的处理
#[test]
fn bug_equals_null_value() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"value": null}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "value",
            "operator": "equals",
            "value": null
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // null 值应该等于 null
    // equals 的实现：expected.is_some_and(|e| actual.as_ref() == Some(e))
    // actual 是 Some(Value::Null)，expected 是 Some(Value::Null)
    // Some(Value::Null) == Some(Value::Null) 为 true
    // 所以应该返回 true
    assert_eq!(result, true, "null 应该等于 null");
}

// ============================================================================
// Bug #9: resolve_field 对嵌套字段的处理
// ============================================================================

/// Bug: resolve_field 不支持嵌套字段访问
#[test]
fn bug_resolve_field_nested() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"data": {"name": "alice"}}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1",
            "field": "data.name",
            "operator": "equals",
            "value": "alice"
        }))
        .unwrap(),
    );

    let result = cond.evaluate(&ctx);

    // 当前实现：resolve_field 不支持嵌套访问
    // step_data.get("data.name") 会返回 None
    // 所以应该返回 false
    assert_eq!(result, false, "当前实现不支持嵌套字段访问");
}
