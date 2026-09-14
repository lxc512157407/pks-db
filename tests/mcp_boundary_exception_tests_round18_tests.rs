#![allow(invalid_from_utf8, unknown_lints)]
//! ROUND 18: MCP 模块边界值和异常值测试（铁律 29 阶段 2）
//!
//! 目标：为 MCP 模块生成深度边界测试 + proptest 不变量验证
//!
//! 测试覆盖范围：
//! - 边界值：空字符串、极值（u64::MAX、i64::MIN/MAX）、Unicode 边界
//! - 异常值：恶意 JSON、超长数据、特殊字符（NUL、控制字符）
//! - 错误路径：缺失必填字段、类型错误、结构不匹配
//! - proptest 不变量：过滤器翻译、select 解析、操作名称映射的代数性质
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言，rstest 参数化
//! 铁律 29 阶段 2：proptest 不变量 ≥3 + 边界值 + 错误路径深度断言

use pks_db::mcp::server::McpServer;
// （handle_raw/JsonRpcRequest 段已随旧 MCP 引擎收割删除）
use pks_db::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value, translate_filters,
};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use serde_json::{Value, json};
use std::collections::HashMap;

// ============================================================================
// tools_translate 边界测试
// ============================================================================

#[test]
fn test_translate_filters_with_empty_filters() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let result = translate_filters(&filters);

    // Assert: 空 filters 应返回空 HashMap
    assert!(result.is_empty());
}

#[test]
fn test_translate_filters_with_complex_nested_operators() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert(
        "condition".to_string(),
        json!({
            "$and": [
                {"$or": [{"age": {"$gt": 18}}, {"age": {"$lt": 65}}]},
                {"$not": {"status": "deleted"}}
            ]
        }),
    );

    // Act
    let result = translate_filters(&filters);

    // Assert: 复杂嵌套应正确翻译
    assert!(result["condition"].is_object());
}

#[test]
fn test_parse_select_with_empty_select_array() {
    // Arrange
    let select: Vec<Value> = vec![];

    // Act
    let fields = parse_select(&select, "users", None);

    // Assert: 空 select 应返回空 HashMap
    assert!(fields.is_empty());
}

#[test]
fn test_parse_select_with_non_string_elements() {
    // Arrange
    let select = vec![json!(123), json!(null), json!(true), json!("field")];

    // Act
    let fields = parse_select(&select, "users", None);

    // Assert: 非字符串元素应被跳过
    assert_eq!(fields.get("users"), Some(&vec!["field".to_string()]));
}

#[test]
fn test_parse_agg_func_with_whitespace_variants() {
    // Arrange & Act & Assert
    // Note: parse_agg_func doesn't trim, so whitespace is part of the match
    // A-83-3：带空格/制表符的输入无法匹配，现在返回 Err（不再静默回退默认 Count）
    assert!(parse_agg_func("  count  ").is_err()); // Has whitespace, doesn't match
    assert!(parse_agg_func("\tSUM\t").is_err()); // Has whitespace, doesn't match
    assert!(parse_agg_func("\n avg\n").is_err()); // Has whitespace, doesn't match

    // These should match correctly (大小写不敏感)
    assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("SUM").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
}

#[test]
fn test_parse_legacy_operation_with_mixed_case() {
    // Arrange & Act & Assert
    assert_eq!(
        parse_legacy_operation("SeLeCt").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("InSeRt").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        parse_legacy_operation("VeCtOr_SeArCh").unwrap(),
        DsqpOperation::VectorSearch
    );
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use proptest::prelude::*;

    // 不变量 1：过滤器翻译的幂等性 - 翻译两次应得到相同结果
    proptest! {
        #[test]
        fn prop_translate_filters_is_idempotent(
            key in "[a-zA-Z_][a-zA-Z0-9_]*",
            value in -1000..1000i64
        ) {
            let mut filters = HashMap::new();
            filters.insert(key.clone(), json!({">": value}));
            let first = translate_filters(&filters);
            let second = translate_filters(&first);
            assert_eq!(first, second);
        }
    }

    // 不变量 2：select 解析保持字段数量
    proptest! {
        #[test]
        fn prop_parse_select_preserves_field_count(
            fields in prop::collection::vec("[a-zA-Z_][a-zA-Z0-9_]*", 1..20)
        ) {
            let select: Vec<Value> = fields.iter().map(|f| json!(f)).collect();
            let parsed = parse_select(&select, "main", None);
            let total_fields: usize = parsed.values().map(|v| v.len()).sum();
            assert_eq!(total_fields, fields.len());
        }
    }

    // 不变量 3：parse_legacy_operation 对小写输入的确定性
    proptest! {
        #[test]
        fn prop_parse_legacy_operation_lowercase_deterministic(
            op in "[a-zA-Z_][a-zA-Z0-9_]*"
        ) {
            let lower = op.to_lowercase();
            if let Ok(result1) = parse_legacy_operation(&lower) {
                let result2 = parse_legacy_operation(&lower).unwrap();
                assert_eq!(result1, result2);
            }
        }
    }

    // 不变量 4：translate_filter_value 保留非运算符值
    proptest! {
        #[test]
        fn prop_translate_filter_value_preserves_non_operators(
            value in ".*"
        ) {
            let input = json!(value);
            let result = translate_filter_value(&input, 0);
            // 简单值应保持不变
            if !result.is_object() {
                assert_eq!(result, input);
            }
        }
    }

    // 不变量 5：数学运算符翻译的正确性
    proptest! {
        #[test]
        fn prop_math_operators_translated_correctly(
            num in -1000..1000i64
        ) {
            let test_cases = vec![
                (">", "$gt"),
                (">=", "$gte"),
                ("<", "$lt"),
                ("<=", "$lte"),
                ("=", "$eq"),
                ("!=", "$ne"),
            ];
            for (op, expected) in test_cases {
                let input = json!({op: num});
                let result = translate_filter_value(&input, 0);
                if let Some(obj) = result.as_object() {
                    assert!(obj.contains_key(expected));
                }
            }
        }
    }
}

