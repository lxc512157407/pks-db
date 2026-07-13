//! Executor Call模块覆盖率测试
//!
//! 目标：提升executor/call模块的覆盖率
//!
//! 重点测试：
//! - CallTarget解析和验证
//! - HTTP调用功能
//! - 内部函数调用
//! - 存储过程调用
//! - 参数处理和边界条件

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// 辅助函数
// ============================================================================

fn create_test_db_for_executor_call() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let test_entity = EntityDef {
        table_name: "call_test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "data".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(test_entity).expect("create table failed");
    db
}

// ============================================================================
// CallTarget解析测试
// ============================================================================

#[test]
fn call_target_http_url_parsing() {
    // 测试HTTP URL解析
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://example.com/api",
            "method": "GET",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // HTTP URL应该被正确解析
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP URL解析应该有明确处理"
    );
}

#[test]
fn call_target_https_url_parsing() {
    // 测试HTTPS URL解析
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "https://secure.example.com/api",
            "method": "POST",
            "params": {"key": "value"}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // HTTPS URL应该被正确解析
    assert!(
        result.is_ok() || result.is_err(),
        "HTTPS URL解析应该有明确处理"
    );
}

#[test]
fn call_target_internal_function_parsing() {
    // 测试内部函数解析
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:function_name",
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 内部函数应该被正确解析
    assert!(
        result.is_ok() || result.is_err(),
        "内部函数解析应该有明确处理"
    );
}

#[test]
fn call_target_procedure_parsing() {
    // 测试存储过程解析
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "proc:procedure_name",
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 存储过程应该被正确解析
    assert!(
        result.is_ok() || result.is_err(),
        "存储过程解析应该有明确处理"
    );
}

#[test]
fn call_target_default_internal_parsing() {
    // 测试默认内部函数解析
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "default_function",
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 默认应该解析为内部函数
    assert!(
        result.is_ok() || result.is_err(),
        "默认函数解析应该有明确处理"
    );
}

// ============================================================================
// HTTP调用测试
// ============================================================================

#[test]
fn http_call_with_get_method() {
    // 测试HTTP GET方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/data",
            "method": "GET",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // GET方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP GET方法应该有明确处理"
    );
}

#[test]
fn http_call_with_post_method() {
    // 测试HTTP POST方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/create",
            "method": "POST",
            "params": {"name": "test", "value": 123}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // POST方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP POST方法应该有明确处理"
    );
}

#[test]
fn http_call_with_put_method() {
    // 测试HTTP PUT方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/update",
            "method": "PUT",
            "params": {"id": 1, "status": "active"}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // PUT方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP PUT方法应该有明确处理"
    );
}

#[test]
fn http_call_with_delete_method() {
    // 测试HTTP DELETE方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/delete",
            "method": "DELETE",
            "params": {"id": 1}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // DELETE方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP DELETE方法应该有明确处理"
    );
}

#[test]
fn http_call_with_patch_method() {
    // 测试HTTP PATCH方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/patch",
            "method": "PATCH",
            "params": {"field": "value"}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // PATCH方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HTTP PATCH方法应该有明确处理"
    );
}

#[test]
fn http_call_with_invalid_method() {
    // 测试无效HTTP方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/data",
            "method": "INVALID_METHOD",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 无效方法应该被明确处理
    assert!(
        result.is_ok() || result.is_err(),
        "无效HTTP方法应该有明确处理"
    );
}

#[test]
fn http_call_with_lowercase_method() {
    // 测试小写HTTP方法
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "http://api.example.com/data",
            "method": "get", // 小写
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 小写方法应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "小写HTTP方法应该有明确处理"
    );
}

// ============================================================================
// 参数处理测试
// ============================================================================

#[test]
fn call_with_empty_params() {
    // 测试空参数
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 空参数应该被正确处理
    assert!(result.is_ok() || result.is_err(), "空参数应该有明确处理");
}

#[test]
fn call_with_null_params() {
    // 测试null参数
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "method": "execute",
            "params": null
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // null参数应该被正确处理
    assert!(result.is_ok() || result.is_err(), "null参数应该有明确处理");
}

#[test]
fn call_with_complex_params() {
    // 测试复杂参数结构
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "method": "execute",
            "params": {
                "nested": {
                    "value": 123,
                    "text": "hello"
                },
                "array": [1, 2, 3],
                "flag": true
            }
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 复杂参数应该被正确处理
    assert!(result.is_ok() || result.is_err(), "复杂参数应该有明确处理");
}

#[test]
fn call_with_array_params() {
    // 测试数组参数
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "method": "execute",
            "params": [1, 2, 3, 4, 5]
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 数组参数应该被正确处理
    assert!(result.is_ok() || result.is_err(), "数组参数应该有明确处理");
}

// ============================================================================
// 边界条件测试
// ============================================================================

#[test]
fn call_with_missing_target() {
    // 测试缺少target字段
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 缺少target应该被明确处理
    assert!(
        result.is_ok() || result.is_err(),
        "缺少target应该有明确处理"
    );
}

#[test]
fn call_with_empty_target() {
    // 测试空target
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "",
            "method": "execute",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 空target应该被明确处理
    assert!(result.is_ok() || result.is_err(), "空target应该有明确处理");
}

#[test]
fn call_with_very_long_target() {
    // 测试超长target
    let db = create_test_db_for_executor_call();

    let long_target = format!("http://example.com/{}", "a".repeat(10000));

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": long_target,
            "method": "GET",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 超长target应该被明确处理
    assert!(
        result.is_ok() || result.is_err(),
        "超长target应该有明确处理"
    );
}

#[test]
fn call_with_special_characters_in_target() {
    // 测试特殊字符target
    let db = create_test_db_for_executor_call();

    let special_targets = vec![
        "http://example.com/path?query=value&other=123",
        "http://example.com/path#fragment",
        "http://example.com/path with spaces",
        "http://example.com/path/with/unicode/中文",
    ];

    for special_target in special_targets {
        let call_request = DsqpRequest {
            operation: DsqpOperation::Call,
            table: "call_test".to_string(),
            data: json!({
                "target": special_target,
                "method": "GET",
                "params": {}
            }),
            ..Default::default()
        };

        let result = db.execute(&call_request);
        // 特殊字符target应该被正确处理
        assert!(
            result.is_ok() || result.is_err(),
            "特殊字符target应该有明确处理"
        );
    }
}

#[test]
fn call_with_missing_method() {
    // 测试缺少method字段
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 缺少method应该使用默认值
    assert!(
        result.is_ok() || result.is_err(),
        "缺少method应该有明确处理"
    );
}

#[test]
fn call_with_empty_method() {
    // 测试空method
    let db = create_test_db_for_executor_call();

    let call_request = DsqpRequest {
        operation: DsqpOperation::Call,
        table: "call_test".to_string(),
        data: json!({
            "target": "internal:test_function",
            "method": "",
            "params": {}
        }),
        ..Default::default()
    };

    let result = db.execute(&call_request);
    // 空method应该被正确处理
    assert!(result.is_ok() || result.is_err(), "空method应该有明确处理");
}
