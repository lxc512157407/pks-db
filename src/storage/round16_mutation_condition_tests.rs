//! ROUND-16: 变异攻击测试 - 条件评估逻辑
//!
//! 对 pipeline_condition.rs 进行深度变异攻击

use serde_json::json;
use std::collections::HashMap;

use crate::storage::pipeline_condition::WhenCondition;

// ============================================================================
// 变异攻击：eval_leaf 边界条件
// ============================================================================

/// 变异攻击：equals 运算符的类型敏感性
#[test]
fn mutation_equals_type_sensitive() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"count": 42}));

    // 数字 42 应该等于数字 42
    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "count", "operator": "equals", "value": 42
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "数字42应该等于数字42");

    // 数字 42 不应该等于字符串 "42"
    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "count", "operator": "equals", "value": "42"
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "数字42不应该等于字符串'42'");
}

/// 变异攻击：notEquals 运算符
#[test]
fn mutation_not_equals() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"name": "alice"}));

    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "name", "operator": "notEquals", "value": "bob"
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "alice != bob 应该为 true");

    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "name", "operator": "notEquals", "value": "alice"
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "alice != alice 应该为 false");
}

/// 变异攻击：greaterThan 运算符
#[test]
fn mutation_greater_than() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"score": 85}));

    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "score", "operator": "greaterThan", "value": 80
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "85 > 80 应该为 true");

    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "score", "operator": "greaterThan", "value": 85
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "85 > 85 应该为 false");

    let cond3 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "score", "operator": "greaterThan", "value": 90
        }))
        .unwrap(),
    );
    assert_eq!(cond3.evaluate(&ctx), false, "85 > 90 应该为 false");
}

/// 变异攻击：lessThanOrEqual 运算符
#[test]
fn mutation_less_than_or_equal() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"count": 10}));

    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "count", "operator": "lessThanOrEqual", "value": 10
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "10 <= 10 应该为 true");

    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "count", "operator": "lessThanOrEqual", "value": 9
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "10 <= 9 应该为 false");

    let cond3 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "count", "operator": "lessThanOrEqual", "value": 11
        }))
        .unwrap(),
    );
    assert_eq!(cond3.evaluate(&ctx), true, "10 <= 11 应该为 true");
}

/// 变异攻击：contains 运算符
#[test]
fn mutation_contains() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"text": "hello world"}));

    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "text", "operator": "contains", "value": "world"
        }))
        .unwrap(),
    );
    assert_eq!(
        cond1.evaluate(&ctx),
        true,
        "'hello world' contains 'world' 应该为 true"
    );

    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "text", "operator": "contains", "value": "xyz"
        }))
        .unwrap(),
    );
    assert_eq!(
        cond2.evaluate(&ctx),
        false,
        "'hello world' contains 'xyz' 应该为 false"
    );

    // 大小写敏感
    let cond3 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "text", "operator": "contains", "value": "World"
        }))
        .unwrap(),
    );
    assert_eq!(cond3.evaluate(&ctx), false, "contains 应该大小写敏感");
}

/// 变异攻击：exists 运算符
#[test]
fn mutation_exists() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"name": "alice"}));

    // 存在的字段
    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "name", "operator": "exists"
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "存在的字段应该返回 true");

    // 不存在的字段
    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "age", "operator": "exists"
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "不存在的字段应该返回 false");
}

/// 变异攻击：isEmpty 运算符
#[test]
fn mutation_is_empty() {
    let mut ctx = HashMap::new();
    ctx.insert(
        "step1".to_string(),
        json!({
            "empty_str": "",
            "non_empty": "hello",
            "empty_arr": [],
            "non_empty_arr": [1, 2],
            "null_val": null,
            "zero": 0,
            "one": 1
        }),
    );

    // 空字符串
    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "empty_str", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "空字符串应该是 empty");

    // 非空字符串
    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "non_empty", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "非空字符串不应该 empty");

    // 空数组
    let cond3 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "empty_arr", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond3.evaluate(&ctx), true, "空数组应该是 empty");

    // 非空数组
    let cond4 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "non_empty_arr", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond4.evaluate(&ctx), false, "非空数组不应该 empty");

    // null 值
    let cond5 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "null_val", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond5.evaluate(&ctx), true, "null 应该是 empty");

    // 零值
    let cond6 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "zero", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond6.evaluate(&ctx), true, "0 应该是 empty");

    // 非零值
    let cond7 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "one", "operator": "isEmpty"
        }))
        .unwrap(),
    );
    assert_eq!(cond7.evaluate(&ctx), false, "1 不应该是 empty");
}

/// 变异攻击：未知运算符
#[test]
fn mutation_unknown_operator() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"name": "alice"}));

    let cond = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "name", "operator": "unknown_op", "value": "test"
        }))
        .unwrap(),
    );

    // 未知运算符应该返回 false
    assert_eq!(cond.evaluate(&ctx), false, "未知运算符应该返回 false");
}

/// 变异攻击：缺失字段
#[test]
fn mutation_missing_field() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"name": "alice"}));

    // step 不存在
    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "nonexistent", "field": "name", "operator": "equals", "value": "alice"
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), false, "不存在的 step 应该返回 false");

    // field 不存在
    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "step": "step1", "field": "nonexistent", "operator": "equals", "value": "alice"
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "不存在的 field 应该返回 false");
}

/// 变异攻击：AND/OR/NOT 组合
#[test]
fn mutation_and_or_not() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"a": 1, "b": 2, "c": 3}));

    // AND: 全部为真
    let cond1 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "and": [
                {"step": "step1", "field": "a", "operator": "equals", "value": 1},
                {"step": "step1", "field": "b", "operator": "equals", "value": 2}
            ]
        }))
        .unwrap(),
    );
    assert_eq!(cond1.evaluate(&ctx), true, "AND 全真应该返回 true");

    // AND: 一个为假
    let cond2 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "and": [
                {"step": "step1", "field": "a", "operator": "equals", "value": 1},
                {"step": "step1", "field": "b", "operator": "equals", "value": 99}
            ]
        }))
        .unwrap(),
    );
    assert_eq!(cond2.evaluate(&ctx), false, "AND 有假应该返回 false");

    // OR: 一个为真
    let cond3 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "or": [
                {"step": "step1", "field": "a", "operator": "equals", "value": 99},
                {"step": "step1", "field": "b", "operator": "equals", "value": 2}
            ]
        }))
        .unwrap(),
    );
    assert_eq!(cond3.evaluate(&ctx), true, "OR 有真应该返回 true");

    // OR: 全部为假
    let cond4 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "or": [
                {"step": "step1", "field": "a", "operator": "equals", "value": 99},
                {"step": "step1", "field": "b", "operator": "equals", "value": 99}
            ]
        }))
        .unwrap(),
    );
    assert_eq!(cond4.evaluate(&ctx), false, "OR 全假应该返回 false");

    // NOT
    let cond5 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "not": {"step": "step1", "field": "a", "operator": "equals", "value": 99}
        }))
        .unwrap(),
    );
    assert_eq!(cond5.evaluate(&ctx), true, "NOT 假应该返回 true");

    let cond6 = WhenCondition::Cond(
        serde_json::from_value(json!({
            "not": {"step": "step1", "field": "a", "operator": "equals", "value": 1}
        }))
        .unwrap(),
    );
    assert_eq!(cond6.evaluate(&ctx), false, "NOT 真应该返回 false");
}
