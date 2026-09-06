//! MCP input validation coverage tests
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言 + 参数化测试
//!
//! 本测试文件覆盖 MCP 层的输入验证逻辑，重点测试：
//! 1. insert 操作的 data 字段验证
//! 2. update 操作的 filters 字段验证
//! 3. delete 操作的 filters 字段验证
//! 4. 边界值和异常输入测试
//! 5. 各操作的数据类型验证
//!
//! 目标：达到 100% 覆盖率并发现潜在的输入验证 bug

use crate::engine::PksDb;
use crate::mcp::McpServer;
use rstest::rstest;
use serde_json::json;

/// 构造内存模式 McpServer（AAA：Arrange）
fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  insert 操作 data 字段验证测试
// ═══════════════════════════════════════════════════════════════════════

/// insert 操作缺少 data 字段应返回明确错误
#[test]
fn insert_missing_data_field_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err(), "insert 缺少 data 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'data' field"),
        "错误信息应包含 'Missing required 'data' field'，实际: {}",
        err_msg
    );
}

/// insert 操作 data 字段为 null 应返回错误
#[test]
fn insert_null_data_field_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": null
    }));

    // Assert
    assert!(result.is_err(), "insert data=null 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'data' field"),
        "错误信息应包含 'Missing required 'data' field'，实际: {}",
        err_msg
    );
}

/// insert 操作 data 字段为空对象应返回表不存在的错误（边界值测试）
#[test]
fn insert_empty_data_object_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": {}
    }));

    // Assert
    // 空 data 对象在输入验证层面是合法的，但因为表不存在会失败
    assert!(result.is_err(), "insert data={{}} 在表不存在时应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// insert 操作 data 字段为非对象类型（如字符串）应返回错误
#[rstest]
#[case(json!("string_data"))]
#[case(json!(123))]
#[case(json!([1, 2, 3]))]
#[case(json!(true))]
fn insert_non_object_data_returns_error(#[case] data: serde_json::Value) {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": data
    }));

    // Assert
    // 非 object 类型的 data 字段应在处理时被拒绝
    // 注意：当前实现可能允许这种情况，如果这是 bug，测试会失败
    let result_str = result.map_err(|e| e.to_string());
    assert!(
        result_str.is_err() || result_str.unwrap().contains("error"),
        "insert data 非对象类型应返回错误或包含错误信息"
    );
}

/// insert 操作包含有效 data 应返回表不存在错误（需要先创建表）
#[test]
fn insert_valid_data_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": {
            "id": 1,
            "name": "test",
            "value": 100
        }
    }));

    // Assert
    // 输入验证层面是合法的，但因为表不存在会失败
    assert!(result.is_err(), "insert 到不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  update 操作 filters 字段验证测试
// ═══════════════════════════════════════════════════════════════════════

/// update 操作缺少 filters 字段应返回明确错误（最高优先级 bug）
#[test]
fn update_missing_filters_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "data": {
            "value": 200
        }
    }));

    // Assert
    assert!(result.is_err(), "update 缺少 filters 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'filters' field"),
        "错误信息应包含 'Missing required 'filters' field'，实际: {}",
        err_msg
    );
    assert!(
        err_msg.contains("unsafe") || err_msg.contains("all rows"),
        "错误信息应提及安全性风险，实际: {}",
        err_msg
    );
}

/// update 操作 filters 字段为 null 应返回错误
#[test]
fn update_null_filters_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "data": { "value": 200 },
        "filters": null
    }));

    // Assert
    assert!(result.is_err(), "update filters=null 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'filters' field"),
        "错误信息应包含 'Missing required 'filters' field'，实际: {}",
        err_msg
    );
}

/// update 操作 filters 字段为空对象应返回表不存在错误（边界值测试）
#[test]
fn update_empty_filters_object_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": {},
        "data": {
            "value": 200
        }
    }));

    // Assert
    // 空 filters 在输入验证层面是合法的，但因为表不存在会失败
    assert!(result.is_err(), "update 到不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// update 操作 filters 字段为非对象类型应返回错误
#[rstest]
#[case(json!("string_filter"))]
#[case(json!(123))]
#[case(json!([1, 2, 3]))]
#[case(json!(true))]
fn update_non_object_filters_returns_error(#[case] filters: serde_json::Value) {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "data": { "value": 200 },
        "filters": filters
    }));

    // Assert
    // 非 object 类型的 filters 字段应在反序列化时被拒绝
    let result_str = result.map_err(|e| e.to_string());
    assert!(
        result_str.is_err() || result_str.unwrap().contains("error"),
        "update filters 非对象类型应返回错误或包含错误信息"
    );
}

/// update 操作包含有效 filters 和 data 应返回表不存在错误
#[test]
fn update_valid_filters_and_data_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": {
            "id": 1
        },
        "data": {
            "value": 200
        }
    }));

    // Assert
    assert!(result.is_err(), "update 到不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// update 操作 filters 字段包含嵌套对象（复杂查询）应返回表不存在错误
#[test]
fn update_complex_nested_filters_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": {
            "id": { "$gt": 10, "$lt": 100 },
            "status": "active"
        },
        "data": {
            "value": 200
        }
    }));

    // Assert
    // 复杂的 filters 嵌套对象在输入验证层面应该被正确处理，但因为表不存在会失败
    assert!(result.is_err(), "update 到不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  delete 操作 filters 字段验证测试（最高优先级）
// ═══════════════════════════════════════════════════════════════════════

/// delete 操作缺少 filters 字段应返回明确错误（最高优先级）
#[test]
fn delete_missing_filters_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err(), "delete 缺少 filters 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'filters' field"),
        "错误信息应包含 'Missing required 'filters' field'，实际: {}",
        err_msg
    );
    assert!(
        err_msg.contains("catastrophic") || err_msg.contains("all rows would be deleted"),
        "错误信息应提及灾难性后果，实际: {}",
        err_msg
    );
}

/// delete 操作 filters 字段为 null 应返回错误
#[test]
fn delete_null_filters_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": null
    }));

    // Assert
    assert!(result.is_err(), "delete filters=null 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Missing required 'filters' field"),
        "错误信息应包含 'Missing required 'filters' field'，实际: {}",
        err_msg
    );
}

/// delete 操作 filters 字段为空对象应返回表不存在错误（边界值测试）
#[test]
fn delete_empty_filters_object_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": {}
    }));

    // Assert
    // 空 filters 在输入验证层面是合法的，但因为表不存在会失败
    assert!(result.is_err(), "delete 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// delete 操作 filters 字段为非对象类型应返回错误
#[rstest]
#[case(json!("string_filter"))]
#[case(json!(123))]
#[case(json!([1, 2, 3]))]
#[case(json!(true))]
fn delete_non_object_filters_returns_error(#[case] filters: serde_json::Value) {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": filters
    }));

    // Assert
    // 非 object 类型的 filters 字段应在反序列化时被拒绝
    let result_str = result.map_err(|e| e.to_string());
    assert!(
        result_str.is_err() || result_str.unwrap().contains("error"),
        "delete filters 非对象类型应返回错误或包含错误信息"
    );
}

/// delete 操作包含有效 filters 应返回表不存在错误
#[test]
fn delete_valid_filters_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": {
            "id": 1
        }
    }));

    // Assert
    assert!(result.is_err(), "delete 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// delete 操作 filters 字段包含嵌套对象应返回表不存在错误
#[test]
fn delete_complex_nested_filters_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": {
            "id": { "$gt": 100 },
            "status": "deleted"
        }
    }));

    // Assert
    assert!(result.is_err(), "delete 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  其他操作的输入验证测试
// ═══════════════════════════════════════════════════════════════════════

/// query 操作无必需字段（可选 filters）应返回表不存在错误
#[test]
fn query_without_filters_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test_table"
    }));

    // Assert
    // query 操作不强制要求 filters（全表查询是合法的），但因为表不存在会失败
    assert!(result.is_err(), "query 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// transact 操作缺少 steps 应返回错误
#[test]
fn transact_missing_steps_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga"
    }));

    // Assert
    assert!(result.is_err(), "transact 缺少 steps 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("requires 'steps' array") || err_msg.contains("steps"),
        "错误信息应提及 steps 字段缺失，实际: {}",
        err_msg
    );
}

/// 未知 operation 应返回错误
#[test]
fn unknown_operation_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "unknown_operation",
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err(), "未知 operation 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Unknown operation") || err_msg.contains("unknown"),
        "错误信息应提及未知操作，实际: {}",
        err_msg
    );
}

/// 缺少 operation 字段应返回错误
#[test]
fn missing_operation_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err(), "缺少 operation 应返回 Err");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("missing") && err_msg.contains("operation"),
        "错误信息应提及 operation 缺失，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  边界值和特殊字符测试
// ═══════════════════════════════════════════════════════════════════════

/// insert data 字段包含大量键值对（边界测试）
#[test]
fn insert_large_data_object_returns_table_error() {
    // Arrange
    let srv = make_server();
    let mut large_data = serde_json::Map::new();
    for i in 0..100 {
        large_data.insert(format!("field_{}", i), json!(i));
    }

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": large_data
    }));

    // Assert
    // 大量字段在输入验证层面应该被正确处理，但因为表不存在会失败
    assert!(result.is_err(), "insert 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// filters 字段键名包含特殊字符应返回表不存在错误
#[test]
fn filters_with_special_characters_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": {
            "field-with-dash": 1,
            "field_with_underscore": 2,
            "field.with.dot": 3
        },
        "data": { "value": 100 }
    }));

    // Assert
    // 特殊字符在字段名中应该被正确处理，但因为表不存在会失败
    assert!(result.is_err(), "update 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// data 字段值包含各种 JSON 类型应返回表不存在错误
#[test]
fn data_with_various_json_types_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": {
            "string_field": "text",
            "number_field": 42,
            "float_field": std::f64::consts::PI,
            "bool_field": true,
            "null_field": null,
            "array_field": [1, 2, 3],
            "nested_field": { "key": "value" }
        }
    }));

    // Assert
    // 各种 JSON 类型应该被正确处理，但因为表不存在会失败
    assert!(result.is_err(), "insert 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// Unicode 字符在字段名和值中应返回表不存在错误
#[test]
fn unicode_in_field_names_and_values_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": {
            "名前": "値",
            "字段": "数据",
            "emoji": "🎉"
        }
    }));

    // Assert
    // Unicode 字符应该被正确处理，但因为表不存在会失败
    assert!(result.is_err(), "insert 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  错误消息质量测试
// ═══════════════════════════════════════════════════════════════════════

/// delete 缺少 filters 的错误消息应强烈警告
#[test]
fn delete_missing_filters_error_message_is_strong() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err());
    let err_msg = result.unwrap_err();

    // 错误消息应该包含强烈的安全警告
    let strong_keywords = ["catastrophic", "unsafe", "dangerous", "all rows"];
    let has_strong_warning = strong_keywords.iter().any(|&kw| err_msg.contains(kw));
    assert!(
        has_strong_warning,
        "delete 缺少 filters 的错误消息应包含强烈警告词，实际: {}",
        err_msg
    );
}

/// update 缺少 filters 的错误消息应警告安全性
#[test]
fn update_missing_filters_error_message_warns_safety() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "data": { "value": 100 }
    }));

    // Assert
    assert!(result.is_err());
    let err_msg = result.unwrap_err();

    // 错误消息应该包含安全性警告
    assert!(
        err_msg.contains("unsafe") || err_msg.contains("all rows"),
        "update 缺少 filters 的错误消息应警告安全性，实际: {}",
        err_msg
    );
}

/// insert 缺少 data 的错误消息应清晰明确
#[test]
fn insert_missing_data_error_message_is_clear() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table"
    }));

    // Assert
    assert!(result.is_err());
    let err_msg = result.unwrap_err();

    // 错误消息应该清晰指出缺失的字段
    assert!(
        err_msg.contains("Missing required 'data' field")
            || (err_msg.contains("data") && err_msg.contains("required")),
        "insert 缺少 data 的错误消息应清晰明确，实际: {}",
        err_msg
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  组合测试（多字段验证）
// ═══════════════════════════════════════════════════════════════════════

/// insert 操作同时缺少 table 和 data 应返回错误
#[test]
fn insert_missing_table_and_data_returns_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert"
    }));

    // Assert
    assert!(result.is_err(), "insert 缺少 table 和 data 应返回 Err");
    let err_msg = result.unwrap_err();

    // 应该优先检测 operation 缺失（因为它是第一个检查的）
    assert!(
        err_msg.contains("operation") || err_msg.contains("data"),
        "错误消息应提及缺失的关键字段，实际: {}",
        err_msg
    );
}

/// update 操作 filters 存在但 data 缺失应返回表不存在错误
#[test]
fn update_with_filters_but_no_data_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": { "id": 1 }
    }));

    // Assert
    // update 操作有 filters 但无 data 在输入验证层面是合法的，但因为表不存在会失败
    assert!(result.is_err(), "update 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// 完整的 insert 请求（包含所有可选字段）应返回表不存在错误
#[test]
fn complete_insert_request_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test_table",
        "data": {
            "id": 1,
            "name": "test"
        },
        "filters": { "status": "active" },
        "ttl": 3600,
        "vector": [1.0, 2.0, 3.0]
    }));

    // Assert
    assert!(result.is_err(), "insert 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// 完整的 update 请求应返回表不存在错误
#[test]
fn complete_update_request_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test_table",
        "filters": { "id": 1 },
        "data": {
            "name": "updated",
            "value": 200
        },
        "ttl": 7200
    }));

    // Assert
    assert!(result.is_err(), "update 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}

/// 完整的 delete 请求应返回表不存在错误
#[test]
fn complete_delete_request_returns_table_error() {
    // Arrange
    let srv = make_server();

    // Act
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test_table",
        "filters": { "id": 1 }
    }));

    // Assert
    eprintln!("[diag-del] ret = {:?}", result);
    assert!(result.is_err(), "delete 在不存在的表应返回错误");
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("表不存在") || err_msg.contains("table"),
        "错误信息应提及表不存在，实际: {}",
        err_msg
    );
}
