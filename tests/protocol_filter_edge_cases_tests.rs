//! protocol::filter 边界案例补充测试（铁律 16/17）。
//!
//! 覆盖可能遗漏的边缘分支：
//! - build_simple_op 的未知操作符分支（_ 匹配）
//! - parse_update_operation 的无效输入分支
//! - 数值型更新操作符的类型不匹配处理

use pks_db::protocol::{FilterOp, UpdateOperation, parse_filter, parse_update_operation};
use serde_json::{Value, json};

// ------------------------------------------------------------------------
// 1. build_simple_op 的未知操作符分支（_ 匹配，line 261）
// ------------------------------------------------------------------------

/// 当遇到未知的操作符时，应回退到 Eq(整个对象)。
#[test]
fn unknown_operator_in_object_falls_back_to_eq() {
    // Arrange - 一个包含未知操作符的对象
    let v = json!({"$unknown_op": "test_value"});
    // Act
    let op = parse_filter("field", &v);
    // Assert - 应该回退到 Eq(整个对象)
    match op {
        FilterOp::Eq(Value::Object(obj)) => {
            // 整个对象被保留
            assert_eq!(obj.get("$unknown_op"), Some(&json!("test_value")));
        }
        other => panic!("期望 Eq(整个对象)，实际 {:?}", other),
    }
}

/// 空对象作为值应解析为 Eq(空对象)。
#[test]
fn empty_object_as_value_becomes_eq_empty_object() {
    let v = json!({});
    let op = parse_filter("field", &v);
    match op {
        FilterOp::Eq(Value::Object(obj)) => {
            assert!(obj.is_empty(), "应为空对象");
        }
        other => panic!("期望 Eq(空对象)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 2. parse_update_operation 的无效输入分支
// ------------------------------------------------------------------------

/// 非对象输入应返回 None。
#[test]
fn parse_update_operation_non_object_returns_none() {
    let result = parse_update_operation(&json!("not_an_object"));
    assert!(result.is_none(), "非对象输入应返回 None");
}

/// 空对象应返回 None（没有有效的更新操作符）。
#[test]
fn parse_update_operation_empty_object_returns_none() {
    let result = parse_update_operation(&json!({}));
    assert!(result.is_none(), "空对象应返回 None");
}

/// 只有未知键的对象应返回 None。
#[test]
fn parse_update_operation_unknown_keys_returns_none() {
    let result = parse_update_operation(&json!({"unknown_key": 123}));
    assert!(result.is_none(), "只有未知键的对象应返回 None");
}

/// null 输入应返回 None。
#[test]
fn parse_update_operation_null_returns_none() {
    let result = parse_update_operation(&Value::Null);
    assert!(result.is_none(), "null 输入应返回 None");
}

/// 数组输入应返回 None。
#[test]
fn parse_update_operation_array_returns_none() {
    let result = parse_update_operation(&json!([1, 2, 3]));
    assert!(result.is_none(), "数组输入应返回 None");
}

// ------------------------------------------------------------------------
// 3. 数值型更新操作符的类型不匹配处理
// ------------------------------------------------------------------------

/// $add 的值不是数字时应返回 None。
#[test]
fn parse_update_operation_add_non_numeric_returns_none() {
    let result = parse_update_operation(&json!({"$add": "not_a_number"}));
    assert!(result.is_none(), "$add 的值不是数字时应返回 None");
}

/// $sub 的值不是数字时应返回 None。
#[test]
fn parse_update_operation_sub_non_numeric_returns_none() {
    let result = parse_update_operation(&json!({"$sub": true}));
    assert!(result.is_none(), "$sub 的值不是数字时应返回 None");
}

/// $mul 的值不是数字时应返回 None。
#[test]
fn parse_update_operation_mul_non_numeric_returns_none() {
    let result = parse_update_operation(&json!({"$mul": {"not": "a_number"}}));
    assert!(result.is_none(), "$mul 的值不是数字时应返回 None");
}

/// $div 的值不是数字时应返回 None。
#[test]
fn parse_update_operation_div_non_numeric_returns_none() {
    let result = parse_update_operation(&json!({"$div": null}));
    assert!(result.is_none(), "$div 的值不是数字时应返回 None");
}

/// $inc 操作符不需要值（存在即可）。
#[test]
fn parse_update_operation_inc_works() {
    let result = parse_update_operation(&json!({"$inc": true}));
    match result {
        Some(UpdateOperation::Inc) => {} // 成功
        other => panic!("期望 Some(Inc)，实际 {:?}", other),
    }
}

/// $dec 操作符不需要值（存在即可）。
#[test]
fn parse_update_operation_dec_works() {
    let result = parse_update_operation(&json!({"$dec": false}));
    match result {
        Some(UpdateOperation::Dec) => {} // 成功
        other => panic!("期望 Some(Dec)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 4. 多操作符优先级测试
// ------------------------------------------------------------------------

/// 当存在多个操作符时，应返回优先级最高的（$set > $unset > ...）。
#[test]
fn parse_update_operation_multiple_ops_returns_highest_priority() {
    let result = parse_update_operation(&json!({
        "$inc": true,
        "$set": 123,
        "$add": 456
    }));
    // $set 优先级最高，应返回 $set
    match result {
        Some(UpdateOperation::Set(v)) => {
            assert_eq!(v, json!(123), "Set 值应为 123");
        }
        other => panic!("期望 Some(Set(123))，实际 {:?}", other),
    }
}

/// $unset 应该有第二优先级。
#[test]
fn parse_update_operation_unset_second_priority() {
    let result = parse_update_operation(&json!({
        "$unset": true,
        "$inc": true
    }));
    match result {
        Some(UpdateOperation::Unset) => {} // 成功
        other => panic!("期望 Some(Unset)，实际 {:?}", other),
    }
}
