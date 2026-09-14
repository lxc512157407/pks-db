//! MCP 综合测试（round18）— 仅保留业务层段
//!
//! （MCP 协议引擎段——handle_raw/initialize/tools/resources/prompts/SSE/jsonrpc——
//!  已随 2026-08-21 plan24 收割删除；本文件保留 tools_translate 与 registry::mcp_tools
//!  仍在编译路径上的业务测试）

use pks_db::mcp::server::registry;
use pks_db::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value,
    translate_filters,
};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// tools_translate::translate_filters() 测试
// ============================================================================

#[test]
fn test_translate_filters_converts_math_operators() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">=": 18, "<": 65}));
    filters.insert("name".to_string(), json!({"!=": "admin"}));

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert_eq!(result["age"], json!({"$gte": 18, "$lt": 65}));
    assert_eq!(result["name"], json!({"$ne": "admin"}));
}

#[test]
fn test_translate_filters_preserves_non_operators() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert_eq!(result["status"], json!("active"));
}

#[test]
fn test_translate_filters_handles_nested_logical_operators() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert(
        "condition".to_string(),
        json!({"$or": [{"age": {"$gt": 18}}]}),
    );

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert!(result["condition"].is_object());
    assert!(result["condition"]["$or"].is_array());
}

#[test]
fn test_translate_filter_value_converts_single_operator() {
    // Arrange
    let value = json!({">": 10});

    // Act
    let result = translate_filter_value(&value, 0);

    // Assert
    assert!(result.is_object());
    assert!(result["$gt"].is_number());
}

#[test]
fn test_translate_filter_value_converts_all_math_operators() {
    // Arrange & Act & Assert
    assert_eq!(
        translate_filter_value(&json!({">": 1}), 0),
        json!({"$gt": 1})
    );
    assert_eq!(
        translate_filter_value(&json!({">=": 2}), 0),
        json!({"$gte": 2})
    );
    assert_eq!(
        translate_filter_value(&json!({"<": 3}), 0),
        json!({"$lt": 3})
    );
    assert_eq!(
        translate_filter_value(&json!({"<=": 4}), 0),
        json!({"$lte": 4})
    );
    assert_eq!(
        translate_filter_value(&json!({"=": 5}), 0),
        json!({"$eq": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"!=": 6}), 0),
        json!({"$ne": 6})
    );
}

// ============================================================================
// tools_translate::parse_select() 测试
// ============================================================================

#[test]
fn test_parse_select_splits_dot_notation() {
    // Arrange
    let select = vec![json!("name"), json!("age"), json!("orders.amount")];

    // Act
    let fields = parse_select(&select, "users", None);

    // Assert
    assert_eq!(fields["users"], vec!["name", "age"]);
    assert_eq!(fields["orders"], vec!["amount"]);
}

#[test]
fn test_parse_select_empty_string_handling() {
    // Arrange
    let select = vec![json!(""), json!("field")];

    // Act
    let fields = parse_select(&select, "users", None);

    // Assert
    assert!(!fields.get("").is_some()); // 空字符串不创建键
    assert_eq!(fields["users"], vec!["field"]);
}

#[test]
fn test_parse_select_multiple_dots() {
    // Arrange
    let select = vec![json!("a.b.c")];

    // Act
    let fields = parse_select(&select, "main", None);

    // Assert
    assert_eq!(fields["a"], vec!["b.c"]);
}

// ============================================================================
// tools_translate::parse_agg_func() 测试
// ============================================================================

#[test]
fn test_parse_agg_func_recognizes_all_functions() {
    // Arrange & Act & Assert
    assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("max").unwrap(), AggregateFunction::Max);
    assert_eq!(parse_agg_func("min").unwrap(), AggregateFunction::Min);
}

#[test]
fn test_parse_agg_func_case_insensitive() {
    // Arrange & Act & Assert
    assert_eq!(parse_agg_func("COUNT").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("Avg").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("AVERAGE").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("MEAN").unwrap(), AggregateFunction::Avg);
}

#[test]
fn test_parse_agg_func_unknown_returns_err() {
    // Arrange & Act — A-83-3：未知聚合函数现在返回 Err（不再回退默认 Count）
    let result = parse_agg_func("unknown");

    // Assert
    assert!(result.is_err());
}

// ============================================================================
// tools_translate::parse_legacy_operation() 测试
// ============================================================================

#[test]
fn test_parse_legacy_operation_recognizes_core_operations() {
    // Arrange & Act & Assert
    assert_eq!(
        parse_legacy_operation("select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        parse_legacy_operation("update").unwrap(),
        DsqpOperation::Update
    );
    assert_eq!(
        parse_legacy_operation("delete").unwrap(),
        DsqpOperation::Delete
    );
    assert_eq!(
        parse_legacy_operation("aggregate").unwrap(),
        DsqpOperation::Aggregate
    );
}

#[test]
fn test_parse_legacy_operation_recognizes_search_operations() {
    // Arrange & Act & Assert
    assert_eq!(
        parse_legacy_operation("vector_search").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        parse_legacy_operation("text_search").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        parse_legacy_operation("hybrid_search").unwrap(),
        DsqpOperation::HybridSearch
    );
}

#[test]
fn test_parse_legacy_operation_case_insensitive() {
    // Arrange & Act
    let result = parse_legacy_operation("SELECT");

    // Assert
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), DsqpOperation::Select);
}

#[test]
fn test_parse_legacy_operation_aliases_work() {
    // Arrange & Act & Assert
    assert_eq!(
        parse_legacy_operation("vectorsearch").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        parse_legacy_operation("textsearch").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        parse_legacy_operation("hybridsearch").unwrap(),
        DsqpOperation::HybridSearch
    );
}

#[test]
fn test_parse_legacy_operation_unknown_returns_error() {
    // Arrange
    let unknown = "nonexistent_operation";

    // Act
    let result = parse_legacy_operation(unknown);

    // Assert
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("unknown operation"));
}

// ============================================================================
// registry::mcp_tools() 测试
// ============================================================================

#[test]
fn test_mcp_tools_returns_five_tools() {
    // Act
    let tools = registry::mcp_tools();

    // Assert
    assert_eq!(tools.len(), 5);
}

#[test]
fn test_mcp_tools_dsqp_execute_is_first() {
    // Act
    let tools = registry::mcp_tools();

    // Assert
    assert_eq!(tools[0]["name"], "dsqp_execute");
}

#[test]
fn test_mcp_tools_all_have_required_fields() {
    // Act
    let tools = registry::mcp_tools();

    // Assert
    for tool in tools {
        assert!(tool["name"].is_string());
        assert!(tool["description"].is_string());
        assert!(tool["inputSchema"].is_object());
        assert!(tool["_meta"]["annotations"].is_object());
    }
}

#[test]
fn test_mcp_tools_dsqp_execute_has_nine_operations() {
    // Act
    let tools = registry::mcp_tools();
    let dsqp_tool = &tools[0];
    let one_of = dsqp_tool["inputSchema"]["oneOf"].as_array().unwrap();

    // Assert
    assert_eq!(one_of.len(), 9);
}

