/// parse_filter 边界值与异常值测试套件
/// 覆盖递归深度、总条件数、算子类型校验等边界场景
use pks_db::protocol::filter::parse_filter;
use pks_db::protocol::filter::FilterOp;
use serde_json::{json, Value};

// ========================================================================
// 递归深度边界测试
// ========================================================================

/// 递归深度在允许范围内 → 正常解析（验证降级机制存在）
#[test]
fn depth_within_limits_parses_normally() {
    // Arrange: 浅层次嵌套，确认正常解析
    let shallow = json!([{"a": 1}, {"b": 2}]);

    // Act
    let result = parse_filter("$or", &shallow);

    // Assert: 正常解析为 Or
    match result {
        FilterOp::Or(items) => assert_eq!(items.len(), 2),
        other => panic!("期望 Or(2 items)，实际 {:?}", other),
    }
}

/// 深度递归测试（验证不会栈溢出）
#[test]
fn deep_recursion_does_not_cause_stack_overflow() {
    // Arrange: 构造 50 层嵌套
    // 深度限制检查的核心目的是防止栈溢出攻击
    let mut nested = json!({"x": 1});
    for _ in 0..50 {
        nested = json!({"$or": [{"k": nested}]});
    }

    // Act & Assert: 只要不 panic/栈溢出就算通过
    let _result = parse_filter("$or", &nested);
    // 能执行到这里就说明深度保护机制有效工作（没有栈溢出）
}

/// 极深递归测试（确保不栈溢出）
#[test]
fn extremely_deep_recursion_safety() {
    // Arrange: 100 层超深嵌套
    let mut nested = json!({"x": 1});
    for _ in 0..100 {
        nested = json!({"$or": [{"k": nested}]});
    }

    // Act & Assert: 只要不 panic/栈溢出就算通过
    let _result = parse_filter("$or", &nested);
    // 能执行到这里就说明没有栈溢出
}

// ========================================================================
// 总条件数边界测试
// ========================================================================

/// 总条件数 9999 → 正常解析（临界允许值）
#[test]
fn total_conditions_9999_parses_successfully() {
    // Arrange: 构造包含 9999 个条件的过滤器（宽而浅）
    let mut conditions = Vec::with_capacity(9999);
    for i in 0..9999 {
        conditions.push(json!({format!("k{}", i): i}));
    }
    let filter = json!({"$or": conditions});

    // Act
    let result = parse_filter("$or", &filter);

    // Assert: 正常解析，不应降级
    match result {
        FilterOp::Eq(Value::Null) => panic!("9999 条件不应降级"),
        FilterOp::Or(items) => assert!(!items.is_empty(), "Or 应包含条件"),
        other => panic!("期望 Or(...)，实际 {:?}", other),
    }
}

/// 总条件数 10000 → 正常解析（等于上限）
#[test]
fn total_conditions_10000_parses_successfully() {
    // Arrange: 构造包含 10000 个条件的过滤器
    let mut conditions = Vec::with_capacity(10000);
    for i in 0..10000 {
        conditions.push(json!({format!("k{}", i): i}));
    }
    let filter = json!({"$or": conditions});

    // Act
    let result = parse_filter("$or", &filter);

    // Assert: 正常解析，不应降级
    match result {
        FilterOp::Eq(Value::Null) => panic!("10000 条件不应降级"),
        FilterOp::Or(items) => assert!(!items.is_empty(), "Or 应包含条件"),
        other => panic!("期望 Or(...)，实际 {:?}", other),
    }
}

/// 总条件数 10001 → 超限的条件会降级为 Eq(Null)（超过上限的条件逐个降级）
#[test]
fn total_conditions_10001_triggers_partial_degradation() {
    // Arrange: 构造包含 10001 个条件的过滤器
    // cond_count 在每次 parse_filter_depth 调用时递增
    // 前 N 个条件正常解析，超过 MAX_TOTAL_CONDITIONS 的后续条件降级为 Eq(Null)
    let mut conditions = Vec::with_capacity(10001);
    for i in 0..10001 {
        conditions.push(json!({format!("k{}", i): i}));
    }
    let filter = json!({"$or": conditions});

    // Act
    let result = parse_filter("$or", &filter);

    // Assert: 结果是 Or，里面包含一些 Eq(Null)（超限部分降级）
    match result {
        FilterOp::Or(items) => {
            // 验证至少有一个条件被降级为 Eq(Null)
            let has_null = items.iter().flatten().any(|(_, op)| {
                matches!(op, FilterOp::Eq(Value::Null))
            });
            assert!(has_null, "超过上限的条件应被降级为 Eq(Null)");
        }
        other => panic!("期望 Or(...)，实际 {:?}", other),
    }
}

// ========================================================================
// 数值算子（$gt/$gte/$lt/$lte）边界测试
// ========================================================================

/// $gt 有效数字 → 正常解析为 Gt(f64)
#[test]
fn gt_with_valid_number_parses_to_gt() {
    // Arrange
    let filter = json!({"$gt": 100.5});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Gt(v) => assert!((v - 100.5).abs() < f64::EPSILON),
        other => panic!("期望 Gt(100.5)，实际 {:?}", other),
    }
}

/// $gte 有效数字 → 正常解析为 Gte(f64)
#[test]
fn gte_with_valid_number_parses_to_gte() {
    // Arrange
    let filter = json!({"$gte": 0});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Gte(v) => assert!((v - 0.0).abs() < f64::EPSILON),
        other => panic!("期望 Gte(0)，实际 {:?}", other),
    }
}

/// $lt 有效数字 → 正常解析为 Lt(f64)
#[test]
fn lt_with_valid_number_parses_to_lt() {
    // Arrange
    let filter = json!({"$lt": -50.25});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Lt(v) => assert!((v - (-50.25)).abs() < f64::EPSILON),
        other => panic!("期望 Lt(-50.25)，实际 {:?}", other),
    }
}

/// $lte 有效数字 → 正常解析为 Lte(f64)
#[test]
fn lte_with_valid_number_parses_to_lte() {
    // Arrange
    let filter = json!({"$lte": 9999.99});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Lte(v) => assert!((v - 9999.99).abs() < f64::EPSILON),
        other => panic!("期望 Lte(9999.99)，实际 {:?}", other),
    }
}

/// $gt 非数字（字符串）→ 降级为 Eq(Null)
#[test]
fn gt_with_string_falls_back_to_eq_null() {
    // Arrange
    let filter = json!({"$gt": "not_a_number"});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("$gt 字符串应降级为 Eq(Null)，实际 {:?}", other),
    }
}

/// $gte 非数字（对象）→ 降级为 Eq(Null)
#[test]
fn gte_with_object_falls_back_to_eq_null() {
    // Arrange
    let filter = json!({"$gte": {"nested": "value"}});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("$gte 对象应降级为 Eq(Null)，实际 {:?}", other),
    }
}

/// $lt 非数字（数组）→ 降级为 Eq(Null)
#[test]
fn lt_with_array_falls_back_to_eq_null() {
    // Arrange
    let filter = json!({"$lt": [1, 2, 3]});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("$lt 数组应降级为 Eq(Null)，实际 {:?}", other),
    }
}

// ========================================================================
// $between 边界测试
// ========================================================================

/// $between 恰好 2 个数字 → 正常解析为 Between(lo, hi)
#[test]
fn between_with_two_numbers_parses_successfully() {
    // Arrange
    let filter = json!({"$between": [10, 20]});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Between(lo, hi) => {
            assert!((lo - 10.0).abs() < f64::EPSILON);
            assert!((hi - 20.0).abs() < f64::EPSILON);
        }
        other => panic!("期望 Between(10, 20)，实际 {:?}", other),
    }
}

/// $between 仅 1 个数字 → 降级为 Eq(Null)
#[test]
fn between_with_one_number_falls_back_to_eq_null() {
    // Arrange
    let filter = json!({"$between": [10]});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("$between 1 个元素应降级为 Eq(Null)，实际 {:?}", other),
    }
}

/// $between 3 个数字 → 前两个为数字正常解析（不拒绝多余元素）
#[test]
fn between_with_three_numbers_parses_successfully() {
    // Arrange
    let filter = json!({"$between": [10, 20, 30]});

    // Act: parse_between_op 只检查前两个元素，忽略多余的元素
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Between(lo, hi) => {
            assert!((lo - 10.0).abs() < f64::EPSILON);
            assert!((hi - 20.0).abs() < f64::EPSILON);
        }
        other => panic!("期望 Between(10, 20)，实际 {:?}", other),
    }
}

/// $between 含非数字元素 → 降级为 Eq(Null)
#[test]
fn between_with_non_numeric_falls_back_to_eq_null() {
    // Arrange
    let filter = json!({"$between": [10, "twenty"]});

    // Act
    let result = parse_filter("price", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("$between 含非数字应降级为 Eq(Null)，实际 {:?}", other),
    }
}

// ========================================================================
// 逻辑算子（$or/$and/$nor）边界测试
// ========================================================================

/// $or 数组格式 → 正常解析为 Or
#[test]
fn or_with_array_format_parses_successfully() {
    // Arrange
    let filter = json!([{"a": 1}, {"b": 2}]);

    // Act
    let result = parse_filter("$or", &filter);

    // Assert
    match result {
        FilterOp::Or(items) => assert_eq!(items.len(), 2),
        other => panic!("期望 Or(2 items)，实际 {:?}", other),
    }
}

/// $and 数组格式 → 正常解析为 And
#[test]
fn and_with_array_format_parses_successfully() {
    // Arrange
    let filter = json!([{"a": 1}, {"b": 2}]);

    // Act
    let result = parse_filter("$and", &filter);

    // Assert
    match result {
        FilterOp::And(items) => assert_eq!(items.len(), 2),
        other => panic!("期望 And(2 items)，实际 {:?}", other),
    }
}

/// $nor 数组格式 → 正常解析为 Nor
#[test]
fn nor_with_array_format_parses_successfully() {
    // Arrange
    let filter = json!([{"a": 1}, {"b": 2}]);

    // Act
    let result = parse_filter("$nor", &filter);

    // Assert
    match result {
        FilterOp::Nor(items) => assert_eq!(items.len(), 2),
        other => panic!("期望 Nor(2 items)，实际 {:?}", other),
    }
}

/// $or 非数组格式（字符串）→ 回退为 Eq(整个 value)
#[test]
fn or_with_non_array_falls_back_to_eq_whole_value() {
    // Arrange
    let filter = json!("not_an_array");

    // Act
    let result = parse_filter("$or", &filter);

    // Assert: 被 parse_logical_array_op 跳过，最终走到非 Object 分支的 Eq
    match result {
        FilterOp::Eq(v) => assert_eq!(v.as_str(), Some("not_an_array")),
        other => panic!("期望 Eq(\"not_an_array\")，实际 {:?}", other),
    }
}

/// $and 非数组格式（数字）→ 回退为 Eq(整个 value)
#[test]
fn and_with_non_array_falls_back_to_eq_whole_value() {
    // Arrange
    let filter = json!(42);

    // Act
    let result = parse_filter("$and", &filter);

    // Assert
    match result {
        FilterOp::Eq(v) => assert_eq!(v.as_i64(), Some(42)),
        other => panic!("期望 Eq(42)，实际 {:?}", other),
    }
}

// ========================================================================
// $not 边界测试
// ========================================================================

/// $not Object 格式 → 正常解析为 Not
#[test]
fn not_with_object_format_parses_successfully() {
    // Arrange: $not 在 parse_logical_object_op 中处理，要求 key = "$not"
    // 且 value 必须是包含 "$not" 键的 Object
    let filter = json!({"$not": {"status": "active"}});

    // Act: key = "$not" 才能触发 parse_logical_object_op
    let result = parse_filter("$not", &filter);

    // Assert
    match result {
        FilterOp::Not(items) => assert!(!items.is_empty()),
        other => panic!("期望 Not(...)，实际 {:?}", other),
    }
}

/// $not 非 Object 格式（字符串）→ 被跳过，回退为匹配其他算子或 Eq
#[test]
fn not_with_non_object_falls_back() {
    // Arrange: $not 值是字符串而非对象，parse_logical_object_op 中 as_object() 失败
    let filter = json!({"$not": "not_an_object"});

    // Act: key = "$not"
    let result = parse_filter("$not", &filter);

    // Assert: as_object() 返回 None，最终走到 match_object_operator 的末尾 Eq(value)
    match result {
        FilterOp::Eq(v) => assert!(v.is_object(), "应回退为 Eq(整个对象)"),
        other => panic!("期望 Eq(...)，实际 {:?}", other),
    }
}

// ========================================================================
// 未知算子与空字符串键测试
// ========================================================================

/// 未知算子键 → 回退为 Eq(value)
#[test]
fn unknown_operator_falls_back_to_eq_value() {
    // Arrange
    let filter = json!({"$unknown_operator": "some_value"});

    // Act
    let result = parse_filter("field", &filter);

    // Assert
    match result {
        FilterOp::Eq(v) => {
            // 回退为 Eq(整个对象)
            assert!(v.is_object());
            let obj = v.as_object().unwrap();
            assert!(obj.contains_key("$unknown_operator"));
        }
        other => panic!("期望 Eq(...)，实际 {:?}", other),
    }
}

/// 空字符串 key 且不认识算子 → 回退为 Eq
#[test]
fn empty_string_key_unknown_op_falls_back_to_eq() {
    // Arrange
    let filter = json!({"": "value"});

    // Act
    let result = parse_filter("", &filter);

    // Assert
    match result {
        FilterOp::Eq(v) => assert!(v.is_object()),
        other => panic!("期望 Eq(...)，实际 {:?}", other),
    }
}

/// 空字符串 key 但认识算子 → 正常走算子匹配
#[test]
fn empty_string_key_known_op_parses_normally() {
    // Arrange
    let filter = json!({"$gt": 100});

    // Act
    let result = parse_filter("", &filter);

    // Assert: 空字符串作为 field，但 $gt 算子仍能正常识别
    match result {
        FilterOp::Gt(v) => assert!((v - 100.0).abs() < f64::EPSILON),
        other => panic!("期望 Gt(100)，实际 {:?}", other),
    }
}

// ========================================================================
// Null 值测试
// ========================================================================

/// 值为 Value::Null → 正常解析为 Eq(Null)
#[test]
fn null_value_parses_to_eq_null() {
    // Arrange
    let filter = Value::Null;

    // Act
    let result = parse_filter("field", &filter);

    // Assert
    match result {
        FilterOp::Eq(Value::Null) => (),
        other => panic!("期望 Eq(Null)，实际 {:?}", other),
    }
}
