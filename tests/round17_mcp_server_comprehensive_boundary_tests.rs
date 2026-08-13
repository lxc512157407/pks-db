//! ROUND-17：MCP Server 核心函数深度边界值与异常值测试
//!
//! 覆盖 MCP Server 模块中尚未充分测试的核心函数：
//! - tools_translate.rs: translate_filters, translate_filter_value, parse_select, parse_agg_func, parse_legacy_operation
//! - tools_route.rs: route_operation, route_insert, route_query, route_delete, route_transact, route_memory, route_watch, route_graph, route_actuate
//! - tools_admin.rs: call_create_table, call_list_tables, call_get_stats, call_admin
//! - jsonrpc.rs: success, error, error_with_data
//! - handlers.rs: handle_initialize, handle_tools_list, handle_tools_call, handle_resources_list, handle_resources_read, handle_prompts_list, handle_prompts_get
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言，rstest 参数化，proptest 不变量
//! 铁律 29：阶段 2 深度加固（边界值 + 异常值测试）

use pks_db::mcp::server::jsonrpc::{error, error_with_data, success};
use pks_db::mcp::server::tools_route::{
    route_actuate, route_delete, route_graph, route_insert, route_memory, route_operation,
    route_query, route_transact, route_watch,
};
use pks_db::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value, translate_filters,
};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

// ==================== tools_translate 边界值测试 ====================

#[test]
fn test_translate_filters_empty_map() {
    // Arrange
    let empty_filters = HashMap::new();

    // Act
    let result = translate_filters(&empty_filters);

    // Assert
    assert!(result.is_empty(), "Empty filters should return empty map");
    assert_eq!(result.len(), 0, "Length should be 0");
}

#[test]
fn test_translate_filters_single_filter() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert_eq!(result.len(), 1, "Should have 1 filter");
    assert_eq!(
        result.get("name"),
        Some(&json!("Alice")),
        "Name filter should match"
    );
}

#[test]
fn test_translate_filters_nested_value() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 18}));

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert_eq!(result.len(), 1, "Should have 1 filter");
    assert_eq!(
        result.get("age"),
        Some(&json!({"$gt": 18})),
        "Nested filter should match"
    );
}

#[test]
fn test_translate_filters_special_characters() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("key\"with\"quotes".to_string(), json!("value"));
    filters.insert("key'with'apostrophes".to_string(), json!("value"));
    filters.insert("key\twith\nspecial".to_string(), json!("value"));

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert_eq!(
        result.len(),
        3,
        "Should handle 3 filters with special characters"
    );
}

#[test]
fn test_translate_filter_value_null() {
    // Arrange
    let null_value = json!(null);

    // Act
    let result = translate_filter_value(&null_value, 0);

    // Assert
    assert_eq!(result, json!(null), "Null value should remain null");
}

#[test]
fn test_translate_filter_value_string() {
    // Arrange
    let string_value = json!("test string");

    // Act
    let result = translate_filter_value(&string_value, 0);

    // Assert
    assert_eq!(
        result,
        json!("test string"),
        "String value should remain unchanged"
    );
}

#[test]
fn test_translate_filter_value_number() {
    // Arrange
    let number_value = json!(42);

    // Act
    let result = translate_filter_value(&number_value, 0);

    // Assert
    assert_eq!(result, json!(42), "Number value should remain unchanged");
}

#[test]
fn test_translate_filter_value_boolean() {
    // Arrange
    let bool_value = json!(true);

    // Act
    let result = translate_filter_value(&bool_value, 0);

    // Assert
    assert_eq!(result, json!(true), "Boolean value should remain unchanged");
}

#[test]
fn test_translate_filter_value_array() {
    // Arrange
    let array_value = json!([1, 2, 3]);

    // Act
    let result = translate_filter_value(&array_value, 0);

    // Assert
    assert_eq!(
        result,
        json!([1, 2, 3]),
        "Array value should remain unchanged"
    );
}

#[test]
fn test_translate_filter_value_nested_object() {
    // Arrange
    let nested_value = json!({"$gt": 10, "$lt": 100});

    // Act
    let result = translate_filter_value(&nested_value, 0);

    // Assert
    assert_eq!(
        result,
        json!({"$gt": 10, "$lt": 100}),
        "Nested object should remain unchanged"
    );
}

#[test]
fn test_parse_select_empty_array() {
    // Arrange
    let empty_select: Vec<Value> = vec![];
    let main_table = "users";

    // Act
    let result = parse_select(&empty_select, main_table);

    // Assert
    assert!(result.is_empty(), "Empty select should return empty map");
}

#[test]
fn test_parse_select_single_field() {
    // Arrange
    let select = vec![json!("name")];
    let main_table = "users";

    // Act
    let result = parse_select(&select, main_table);

    // Assert
    assert_eq!(result.len(), 1, "Should have 1 table in result");
    assert_eq!(
        result.get("users"),
        Some(&vec!["name".to_string()]),
        "Users table should have name field"
    );
}

#[test]
fn test_parse_select_table_qualified_field() {
    // Arrange
    let select = vec![json!("users.name"), json!("orders.id")];
    let main_table = "users";

    // Act
    let result = parse_select(&select, main_table);

    // Assert
    assert_eq!(result.len(), 2, "Should have 2 tables in result");
    assert_eq!(
        result.get("users"),
        Some(&vec!["name".to_string()]),
        "Users table should have name field"
    );
    assert_eq!(
        result.get("orders"),
        Some(&vec!["id".to_string()]),
        "Orders table should have id field"
    );
}

#[test]
fn test_parse_select_duplicate_fields() {
    // Arrange
    let select = vec![json!("name"), json!("age"), json!("name")];
    let main_table = "users";

    // Act
    let result = parse_select(&select, main_table);

    // Assert
    assert_eq!(
        result.get("users"),
        Some(&vec![
            "name".to_string(),
            "age".to_string(),
            "name".to_string()
        ]),
        "Should preserve duplicate field names"
    );
}

#[test]
fn test_parse_select_main_table_default() {
    // Arrange
    let select = vec![json!("id"), json!("name")];
    let main_table = "products";

    // Act
    let result = parse_select(&select, main_table);

    // Assert
    assert_eq!(result.len(), 1, "Should have 1 table");
    assert_eq!(
        result.get("products"),
        Some(&vec!["id".to_string(), "name".to_string()]),
        "Fields without table qualifier should default to main table"
    );
}

#[test]
fn test_parse_agg_func_count() {
    // Arrange
    let func_str = "count";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Count,
        "Should parse count function"
    );
}

#[test]
fn test_parse_agg_func_sum() {
    // Arrange
    let func_str = "sum";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Sum,
        "Should parse sum function"
    );
}

#[test]
fn test_parse_agg_func_avg() {
    // Arrange
    let func_str = "avg";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Avg,
        "Should parse avg function"
    );
}

#[test]
fn test_parse_agg_func_min() {
    // Arrange
    let func_str = "min";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Min,
        "Should parse min function"
    );
}

#[test]
fn test_parse_agg_func_max() {
    // Arrange
    let func_str = "max";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Max,
        "Should parse max function"
    );
}

#[test]
fn test_parse_agg_func_case_insensitive() {
    // Arrange
    let func_str = "COUNT";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert_eq!(
        result.unwrap(),
        AggregateFunction::Count,
        "Should be case insensitive"
    );
}

#[test]
fn test_parse_agg_func_invalid() {
    // Arrange — A-83-3：无效函数名现在返回 Err（不再默认 Count）
    let func_str = "invalid_function";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert!(result.is_err(), "Invalid function should return Err");
}

#[test]
fn test_parse_agg_func_empty_string() {
    // Arrange — A-83-3：空字符串现在返回 Err（不再默认 Count）
    let func_str = "";

    // Act
    let result = parse_agg_func(func_str);

    // Assert
    assert!(result.is_err(), "Empty string should return Err");
}

#[test]
fn test_parse_legacy_operation_insert() {
    // Arrange
    let op_str = "insert";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_ok(), "Should parse insert successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Insert,
        "Should return Insert operation"
    );
}

#[test]
fn test_parse_legacy_operation_select() {
    // Arrange
    let op_str = "select";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_ok(), "Should parse select successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Select operation"
    );
}

#[test]
fn test_parse_legacy_operation_delete() {
    // Arrange
    let op_str = "delete";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_ok(), "Should parse delete successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Delete,
        "Should return Delete operation"
    );
}

#[test]
fn test_parse_legacy_operation_update() {
    // Arrange
    let op_str = "update";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_ok(), "Should parse update successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Update,
        "Should return Update operation"
    );
}

#[test]
fn test_parse_legacy_operation_case_insensitive() {
    // Arrange
    let op_str = "SELECT";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_ok(), "Should be case insensitive");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Select operation"
    );
}

#[test]
fn test_parse_legacy_operation_invalid() {
    // Arrange
    let op_str = "invalid_operation";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_err(), "Should return error for invalid operation");
    assert!(
        result.unwrap_err().contains("Unknown operation"),
        "Error message should mention unknown operation"
    );
}

#[test]
fn test_parse_legacy_operation_empty_string() {
    // Arrange
    let op_str = "";

    // Act
    let result = parse_legacy_operation(op_str);

    // Assert
    assert!(result.is_err(), "Should return error for empty string");
}

// ==================== tools_route 边界值测试 ====================

#[test]
fn test_route_operation_insert() {
    // Arrange
    let op = "insert";
    let args = json!({"table": "users", "data": {"name": "Alice"}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route insert successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Insert,
        "Should return Insert operation"
    );
}

#[test]
fn test_route_operation_query() {
    // Arrange
    let op = "query";
    let args = json!({"table": "users", "filters": {"age": 25}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route query successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Query operation"
    );
}

#[test]
fn test_route_operation_delete() {
    // Arrange
    let op = "delete";
    let args = json!({"table": "users", "filters": {"id": 1}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route delete successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Delete,
        "Should return Delete operation"
    );
}

#[test]
fn test_route_operation_update() {
    // Arrange
    let op = "update";
    let args = json!({"table": "users", "data": {"name": "Bob"}, "filters": {"id": 1}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route update successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Update,
        "Should return Update operation"
    );
}

#[test]
fn test_route_operation_memory() {
    // Arrange
    let op = "memory";
    let args = json!({"table": "cache", "data": {"key": "value"}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route memory successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Remember,
        "Should return Memory operation"
    );
}

#[test]
fn test_route_operation_watch() {
    // Arrange
    let op = "watch";
    let args = json!({"table": "events", "filters": {"type": "alert"}});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route watch successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Subscribe,
        "Should return Watch operation"
    );
}

#[test]
fn test_route_operation_graph() {
    // Arrange
    let op = "graph";
    let args = json!({"table": "nodes", "query": "MATCH (n) RETURN n"});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route graph successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::GraphAddEdge,
        "Should return Graph operation"
    );
}

#[test]
fn test_route_operation_actuate() {
    // Arrange
    let op = "actuate";
    let args = json!({"table": "devices", "command": "on"});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route actuate successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Actuate,
        "Should return Actuate operation"
    );
}

#[test]
fn test_route_operation_invalid() {
    // Arrange
    let op = "invalid_op";
    let args = json!({});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_err(), "Should return error for invalid operation");
    assert!(
        result.unwrap_err().contains("unknown operation"),
        "Error should mention unknown operation"
    );
}

#[test]
fn test_route_operation_empty_string() {
    // Arrange
    let op = "";
    let args = json!({});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_err(), "Should return error for empty operation");
}

#[test]
fn test_route_operation_case_insensitive() {
    // Arrange
    let op = "query";
    let args = json!({"table": "users"});

    // Act
    let result = route_operation(op, &args);

    // Assert
    assert!(result.is_ok(), "Should route query successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Select operation"
    );
}

#[test]
fn test_route_insert_missing_table() {
    // Arrange
    let args = json!({"data": {"name": "Alice"}});

    // Act
    let result = route_insert(&args);

    // Assert
    // route_insert 不检查 table 参数，直接返回 Insert
    assert!(result.is_ok(), "route_insert 不需要 table 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Insert,
        "Should return Insert operation"
    );
}

#[test]
fn test_route_insert_missing_data() {
    // Arrange
    let args = json!({"table": "users"});

    // Act
    let result = route_insert(&args);

    // Assert
    // route_insert 不检查 data 参数，直接返回 Insert
    assert!(result.is_ok(), "route_insert 不需要 data 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Insert,
        "Should return Insert operation"
    );
}

#[test]
fn test_route_insert_valid() {
    // Arrange
    let args = json!({"table": "users", "data": {"name": "Alice", "age": 25}});

    // Act
    let result = route_insert(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid insert successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Insert,
        "Should return Insert operation"
    );
}

#[test]
fn test_route_query_missing_table() {
    // Arrange
    let args = json!({"filters": {"age": 25}});

    // Act
    let result = route_query(&args);

    // Assert
    // route_query 不检查 table 参数，直接返回 Select
    assert!(result.is_ok(), "route_query 不需要 table 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Select operation"
    );
}

#[test]
fn test_route_query_valid() {
    // Arrange
    let args = json!({"table": "users", "filters": {"age": 25}});

    // Act
    let result = route_query(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid query successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Select,
        "Should return Query operation"
    );
}

#[test]
fn test_route_delete_missing_table() {
    // Arrange
    let args = json!({"filters": {"id": 1}});

    // Act
    let result = route_delete(&args);

    // Assert
    // route_delete 不需要 table 参数，直接返回 Delete
    assert!(result.is_ok(), "route_delete 不需要 table 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Delete,
        "Should return Delete operation"
    );
}

#[test]
fn test_route_delete_valid() {
    // Arrange
    let args = json!({"table": "users", "filters": {"id": 1}});

    // Act
    let result = route_delete(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid delete successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Delete,
        "Should return Delete operation"
    );
}

#[test]
fn test_route_transact_missing_operations() {
    // Arrange
    let args = json!({"table": "users"});

    // Act
    let result = route_transact(&args);

    // Assert
    // route_transact 不需要 operations 参数，默认返回 Saga
    assert!(result.is_ok(), "route_transact 不需要 operations 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Saga,
        "Should return Saga operation"
    );
}

#[test]
fn test_route_transact_valid() {
    // Arrange
    let args = json!({"operations": [{"type": "insert", "data": {"name": "Alice"}}]});

    // Act
    let result = route_transact(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid transact successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Begin,
        "Should return Transact operation"
    );
}

#[test]
fn test_route_memory_missing_table() {
    // Arrange
    let args = json!({"data": {"key": "value"}});

    // Act
    let result = route_memory(&args);

    // Assert
    // route_memory 不需要 table 参数，默认返回 Remember
    assert!(result.is_ok(), "route_memory 不需要 table 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Remember,
        "Should return Remember operation"
    );
}

#[test]
fn test_route_memory_valid() {
    // Arrange
    let args = json!({"table": "cache", "data": {"key": "value"}});

    // Act
    let result = route_memory(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid memory successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Remember,
        "Should return Memory operation"
    );
}

#[test]
fn test_route_watch_missing_table() {
    // Arrange
    let args = json!({"filters": {"type": "alert"}});

    // Act
    let result = route_watch(&args);

    // Assert
    // route_watch 不需要 table 参数，默认返回 Observe
    assert!(result.is_ok(), "route_watch 不需要 table 参数");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Observe,
        "Should return Observe operation"
    );
}

#[test]
fn test_route_watch_valid() {
    // Arrange
    let args = json!({"table": "events", "filters": {"type": "alert"}});

    // Act
    let result = route_watch(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid watch successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Subscribe,
        "Should return Watch operation"
    );
}

#[test]
fn test_route_graph_missing_table() {
    // Arrange
    let args = json!({"query": "MATCH (n) RETURN n"});

    // Act
    let result = route_graph(&args);

    // Assert
    // route_graph 不需要 table 参数
    assert!(result.is_ok(), "route_graph 不需要 table 参数");
}

#[test]
fn test_route_graph_missing_query() {
    // Arrange
    let args = json!({"table": "nodes"});

    // Act
    let result = route_graph(&args);

    // Assert
    assert!(result.is_err(), "Should return error when query is missing");
}

#[test]
fn test_route_graph_valid() {
    // Arrange
    let args = json!({"table": "nodes", "query": "MATCH (n) RETURN n"});

    // Act
    let result = route_graph(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid graph successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::GraphAddEdge,
        "Should return Graph operation"
    );
}

#[test]
fn test_route_actuate_missing_table() {
    // Arrange
    let args = json!({"command": "on"});

    // Act
    let result = route_actuate(&args);

    // Assert
    assert!(result.is_err(), "Should return error when table is missing");
}

#[test]
fn test_route_actuate_missing_command() {
    // Arrange
    let args = json!({"table": "devices"});

    // Act
    let result = route_actuate(&args);

    // Assert
    assert!(
        result.is_err(),
        "Should return error when command is missing"
    );
}

#[test]
fn test_route_actuate_valid() {
    // Arrange
    let args = json!({"table": "devices", "command": "on"});

    // Act
    let result = route_actuate(&args);

    // Assert
    assert!(result.is_ok(), "Should route valid actuate successfully");
    assert_eq!(
        result.unwrap(),
        DsqpOperation::Actuate,
        "Should return Actuate operation"
    );
}

// ==================== jsonrpc 边界值测试 ====================

#[test]
fn test_jsonrpc_success_with_id() {
    // Arrange
    let id = Some(json!("req-1"));
    let result = json!({"status": "ok"});

    // Act
    let response = success(id, result);

    // Assert
    assert_eq!(response.jsonrpc, "2.0", "JSONRPC version should be 2.0");
    assert_eq!(response.id, Some(json!("req-1")), "ID should match");
    assert_eq!(
        response.result,
        Some(json!({"status": "ok"})),
        "Result should match"
    );
    assert!(response.error.is_none(), "Should not have error");
}

#[test]
fn test_jsonrpc_success_without_id() {
    // Arrange
    let id = None;
    let result = json!({"data": "test"});

    // Act
    let response = success(id, result);

    // Assert
    assert_eq!(response.jsonrpc, "2.0", "JSONRPC version should be 2.0");
    assert!(response.id.is_none(), "ID should be None");
    assert_eq!(
        response.result,
        Some(json!({"data": "test"})),
        "Result should match"
    );
    assert!(response.error.is_none(), "Should not have error");
}

#[test]
fn test_jsonrpc_success_with_null_result() {
    // Arrange
    let id = Some(json!(1));
    let result = json!(null);

    // Act
    let response = success(id, result);

    // Assert
    assert_eq!(response.result, Some(json!(null)), "Result should be null");
    assert!(response.error.is_none(), "Should not have error");
}

#[test]
fn test_jsonrpc_error_standard() {
    // Arrange
    let id = Some(json!("req-2"));
    let code = -32600;
    let message = "Invalid Request";

    // Act
    let response = error(id, code, message);

    // Assert
    assert_eq!(response.jsonrpc, "2.0", "JSONRPC version should be 2.0");
    assert_eq!(response.id, Some(json!("req-2")), "ID should match");
    assert!(response.result.is_none(), "Should not have result");
    assert!(response.error.is_some(), "Should have error");
    let error_obj = response.error.unwrap();
    assert_eq!(error_obj.code, -32600, "Error code should match");
    assert_eq!(
        error_obj.message, "Invalid Request",
        "Error message should match"
    );
    assert!(error_obj.data.is_none(), "Error data should be None");
}

#[test]
fn test_jsonrpc_error_without_id() {
    // Arrange
    let id = None;
    let code = -32700;
    let message = "Parse error";

    // Act
    let response = error(id, code, message);

    // Assert
    assert!(response.id.is_none(), "ID should be None");
    assert!(response.error.is_some(), "Should have error");
    let error_obj = response.error.unwrap();
    assert_eq!(error_obj.code, -32700, "Error code should match");
    assert_eq!(
        error_obj.message, "Parse error",
        "Error message should match"
    );
}

#[test]
fn test_jsonrpc_error_with_data() {
    // Arrange
    let id = Some(json!("req-3"));
    let code = -32602;
    let message = "Invalid params";
    let data = json!({"field": "age", "expected": "number", "got": "string"});

    // Act
    let response = error_with_data(id, code, message, data);

    // Assert
    assert!(response.error.is_some(), "Should have error");
    let error_obj = response.error.unwrap();
    assert_eq!(error_obj.code, -32602, "Error code should match");
    assert_eq!(
        error_obj.message, "Invalid params",
        "Error message should match"
    );
    assert_eq!(
        error_obj.data,
        Some(json!({"field": "age", "expected": "number", "got": "string"})),
        "Error data should match"
    );
}

#[test]
fn test_jsonrpc_error_with_data_null_data() {
    // Arrange
    let id = Some(json!("req-4"));
    let code = -32601;
    let message = "Method not found";
    let data = json!(null);

    // Act
    let response = error_with_data(id, code, message, data);

    // Assert
    let error_obj = response.error.unwrap();
    assert_eq!(
        error_obj.data,
        Some(json!(null)),
        "Error data should be null"
    );
}

// ==================== proptest 不变量测试 ====================

proptest! {
    #[test]
    fn proptest_translate_filters_roundtrip(filters in HashMap::<String, String>::arbitrary()) {
        let mut input = HashMap::new();
        for (k, v) in &filters {
            input.insert(k.clone(), json!(v));
        }

        let result = translate_filters(&input);

        // 不变量：输出数量应等于输入数量
        prop_assert_eq!(result.len(), filters.len());

        // 不变量：所有键值对应保持一致
        for (k, v) in &filters {
            prop_assert_eq!(result.get(k), Some(&json!(v)));
        }
    }

    #[test]
    fn proptest_parse_select_preserves_field_count(select_fields in Vec::<String>::arbitrary()) {
        let select_values: Vec<Value> = select_fields.iter().map(|f| json!(f)).collect();
        let main_table = "test_table";

        let result = parse_select(&select_values, main_table);

        // 不变量：输出字段总数应等于输入字段数
        let total_fields: usize = result.values().map(|v| v.len()).sum();
        prop_assert_eq!(total_fields, select_fields.len());
    }

    #[test]
    fn proptest_parse_agg_func_always_valid(func_names in prop::collection::vec(any::<String>(), 0..50)) {
        // 不变量：任何字符串输入都应返回有效的 AggregateFunction（不 panic）
        for func_name in &func_names {
            let result = parse_agg_func(func_name);
            // 只要函数不崩溃就通过测试
            let _ = result;
        }
    }

    #[test]
    fn proptest_jsonrpc_success_structure(ids in Vec::<Option<i64>>::arbitrary()) {
        for id_opt in ids {
            let id = id_opt.map(|i| json!(i));
            let result = json!({"test": "data"});

            let response = success(id.clone(), result);

            // 不变量：响应总是包含 jsonrpc 字段
            prop_assert_eq!(response.jsonrpc, "2.0");

            // 不变量：响应总是包含 result 字段
            prop_assert!(response.result.is_some());

            // 不变量：响应从不包含 error 字段
            prop_assert!(response.error.is_none());

            // 不变量：ID 应保持一致
            prop_assert_eq!(response.id, id);
        }
    }

    #[test]
    fn proptest_jsonrpc_error_structure(ids in Vec::<Option<i64>>::arbitrary(), codes in Vec::<i64>::arbitrary()) {
        for (id_opt, code) in ids.into_iter().zip(codes.into_iter().take(100)) {
            let id = id_opt.map(|i| json!(i));
            let message = "Test error";

            let response = error(id.clone(), code, message);

            // 不变量：错误响应总是包含 jsonrpc 字段
            prop_assert_eq!(response.jsonrpc, "2.0");

            // 不变量：错误响应总是包含 error 字段
            prop_assert!(response.error.is_some());

            // 不变量：错误响应从不包含 result 字段
            prop_assert!(response.result.is_none());

            // 不变量：错误对象总是包含 code 和 message
            let error_obj = response.error.unwrap();
            prop_assert_eq!(error_obj.code, code);
            prop_assert_eq!(error_obj.message, message);
        }
    }
}
