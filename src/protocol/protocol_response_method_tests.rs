/// 覆盖率驱动测试：src/protocol/response.rs 核心方法
///
/// 测试 DsqpResponse 的基础构造方法：
/// - ok: 基础成功响应
/// - err: 错误响应（含 DsqpError 处理）
/// - ok_empty: 空数据成功响应
/// - err_simple: 简单错误响应
/// - from_error: PksError 错误映射
use crate::protocol::{DsqpResponse, DsqpErrorCode, DsqpError, DsqpSuggestion};
use crate::error::PksError;
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// ok() 方法测试
// =========================================================================

#[test]
fn ok_basic_success_response() {
    // AAA: 测试基础成功响应构造
    let mut data = vec![];
    let mut row = HashMap::new();
    row.insert("result".into(), json!(42));
    data.push(row.clone());

    let response = DsqpResponse::ok("select", "test_table", data, Some(1));

    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "select");
    assert_eq!(response.table, "test_table");
    assert_eq!(response.data.len(), 1);
    assert_eq!(response.total, Some(1));
    assert!(response.error.is_none());
    assert!(response.error_code.is_none());
    assert_eq!(response.data[0]["result"], 42);
}

#[test]
fn ok_with_none_total() {
    // AAA: 测试无 total 的成功响应
    let data = vec![];

    let response = DsqpResponse::ok("insert", "users", data, None);

    assert_eq!(response.status, "success");
    assert_eq!(response.total, None);
    assert_eq!(response.data.len(), 0);
}

#[test]
fn ok_with_zero_total() {
    // AAA: 测试 total=0 的成功响应（边界情况）
    let response = DsqpResponse::ok("delete", "logs", vec![], Some(0));

    assert_eq!(response.total, Some(0));
    assert_eq!(response.data.len(), 0);
}

// =========================================================================
// err() 方法测试
// =========================================================================

#[test]
fn err_basic_error_response() {
    // AAA: 测试基础错误响应构造
    let error = DsqpError {
        code: DsqpErrorCode::TableNotFound,
        message: "Table 'users' not found".to_string(),
        retryable: false,
        suggestion: None,
    };

    let response = DsqpResponse::err("select", "users", error.clone());

    assert_eq!(response.status, "error");
    assert_eq!(response.operation, "select");
    assert_eq!(response.table, "users");
    assert_eq!(response.error, Some("Table 'users' not found".to_string()));
    assert_eq!(response.error_code, Some(DsqpErrorCode::TableNotFound));
    assert_eq!(response.retryable, Some(false));
    assert_eq!(response.data.len(), 0);
    assert_eq!(response.total, None);
}

#[test]
fn err_retryable_error() {
    // AAA: 测试可重试错误响应
    let error = DsqpError {
        code: DsqpErrorCode::ConnectionTimeout,
        message: "Database connection timeout".to_string(),
        retryable: true,
        suggestion: None,
    };

    let response = DsqpResponse::err("query", "data", error);

    assert_eq!(response.status, "error");
    assert_eq!(response.retryable, Some(true));
    assert_eq!(response.error_code, Some(DsqpErrorCode::ConnectionTimeout));
}

#[test]
fn err_with_suggestion() {
    // AAA: 测试带建议的错误响应
    let suggestion = DsqpSuggestion::RetryWithBackoff {
        base_delay_ms: 1000,
        max_delay_ms: 30000,
    };

    let error = DsqpError {
        code: DsqpErrorCode::RateLimited,
        message: "Too many requests".to_string(),
        retryable: true,
        suggestion: Some(suggestion),
    };

    let response = DsqpResponse::err("insert", "logs", error);

    assert_eq!(response.status, "error");
    assert!(response.suggestion.is_some());
    assert_eq!(response.retryable, Some(true));
}

// =========================================================================
// ok_empty() 方法测试
// =========================================================================

#[test]
fn ok_empty_no_data_no_total() {
    // AAA: 测试空数据成功响应
    let response = DsqpResponse::ok_empty("delete", "temp_data");

    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "delete");
    assert_eq!(response.table, "temp_data");
    assert_eq!(response.data.len(), 0);
    assert_eq!(response.total, None);
    assert!(response.error.is_none());
}

#[test]
fn ok_empty_convenience_method() {
    // AAA: 验证 ok_empty 是 ok() 的便捷方法
    let response1 = DsqpResponse::ok_empty("update", "config");
    let response2 = DsqpResponse::ok("update", "config", vec![], None);

    assert_eq!(response1.status, response2.status);
    assert_eq!(response1.operation, response2.operation);
    assert_eq!(response1.table, response2.table);
    assert_eq!(response1.data.len(), response2.data.len());
    assert_eq!(response1.total, response2.total);
}

// =========================================================================
// err_simple() 方法测试
// =========================================================================

#[test]
fn err_simple_basic_usage() {
    // AAA: 测试简单错误响应
    let response = DsqpResponse::err_simple(
        "insert",
        "users",
        DsqpErrorCode::InvalidRequest,
        "Missing required field: email"
    );

    assert_eq!(response.status, "error");
    assert_eq!(response.operation, "insert");
    assert_eq!(response.table, "users");
    assert_eq!(response.error, Some("Missing required field: email".to_string()));
    assert_eq!(response.error_code, Some(DsqpErrorCode::InvalidRequest));
    assert_eq!(response.retryable, Some(false));
    assert!(response.suggestion.is_none());
}

#[test]
fn err_simple_different_error_codes() {
    // AAA: 测试不同错误代码的简单错误响应
    let error_codes = vec![
        DsqpErrorCode::PermissionDenied,
        DsqpErrorCode::OperationNotSupported,
        DsqpErrorCode::EngineError,
    ];

    for (i, code) in error_codes.iter().enumerate() {
        let response = DsqpResponse::err_simple(
            "select",
            "test",
            *code,
            &format!("Error message {}", i)
        );

        assert_eq!(response.error_code, Some(*code));
        assert_eq!(response.error, Some(format!("Error message {}", i)));
    }
}

#[test]
fn err_simple_no_suggestion() {
    // AAA: 验证简单错误响应没有建议
    let response = DsqpResponse::err_simple(
        "delete",
        "logs",
        DsqpErrorCode::ActionNotAllowed,
        "Delete permission denied"
    );

    assert!(response.suggestion.is_none());
    assert_eq!(response.retryable, Some(false));
}

// =========================================================================
// from_error() 方法测试
// =========================================================================

#[test]
fn from_error_table_not_found() {
    // AAA: 测试 TableNotFound 映射
    let pks_error = PksError::TableNotFound("users".to_string());

    let response = DsqpResponse::from_error("select", "users", &pks_error);

    assert_eq!(response.status, "error");
    assert_eq!(response.error_code, Some(DsqpErrorCode::TableNotFound));
    assert!(response.error.as_ref().unwrap().contains("users"));
}

#[test]
fn from_error_permission_denied() {
    // AAA: 测试 PermissionDenied 映射
    let pks_error = PksError::PermissionDenied("Admin access required".to_string());

    let response = DsqpResponse::from_error("backup", "system", &pks_error);

    assert_eq!(response.status, "error");
    assert_eq!(response.error_code, Some(DsqpErrorCode::ActionNotAllowed));
    assert!(response.error.as_ref().unwrap().contains("Admin access required"));
}

#[test]
fn from_error_invalid_operation() {
    // AAA: 测试 InvalidOperation 映射
    let pks_error = PksError::InvalidOperation("Cannot drop system table".to_string());

    let response = DsqpResponse::from_error("drop_table", "schema", &pks_error);

    assert_eq!(response.status, "error");
    assert_eq!(response.error_code, Some(DsqpErrorCode::OperationNotSupported));
}

#[test]
fn from_error_validation_error() {
    // AAA: 测试 ValidationError 映射
    let pks_error = PksError::ValidationError("Invalid pagination limit".to_string());

    let response = DsqpResponse::from_error("select", "data", &pks_error);

    assert_eq!(response.status, "error");
    assert_eq!(response.error_code, Some(DsqpErrorCode::InvalidRequest));
}

#[test]
fn from_error_fallback_to_engine_error() {
    // AAA: 测试未明确映射的错误类型默认映射到 EngineError
    let pks_error = PksError::IoError(std::io::Error::new(std::io::ErrorKind::NotFound, "file not found"));

    let response = DsqpResponse::from_error("insert", "logs", &pks_error);

    assert_eq!(response.status, "error");
    assert_eq!(response.error_code, Some(DsqpErrorCode::EngineError));
}

// =========================================================================
// proptest 不变量（铁律 29）
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：ok() 响应始终为 success 状态
    #[test]
    fn prop_ok_always_success(
        total in 0u64..1000u64,
        data_size in 0usize..100usize,
    ) {
        let data: Vec<HashMap<String, serde_json::Value>> = (0..data_size)
            .map(|_| HashMap::new())
            .collect();

        let response = DsqpResponse::ok("select", "test", data, Some(total));

        prop_assert_eq!(response.status, "success");
        prop_assert!(response.error.is_none());
        prop_assert_eq!(response.total, Some(total));
    }

    /// 不变量：err() 响应始终为 error 状态且 data 为空
    #[test]
    fn prop_err_always_error_state(
        retryable in proptest::bool::ANY,
    ) {
        let error = DsqpError {
            code: DsqpErrorCode::EngineError,
            message: "Test error".to_string(),
            retryable,
            suggestion: None,
        };

        let response = DsqpResponse::err("test", "test", error);

        prop_assert_eq!(response.status, "error");
        prop_assert_eq!(response.data.len(), 0);
        prop_assert_eq!(response.total, None);
        prop_assert_eq!(response.retryable, Some(retryable));
    }

    /// 不变量：ok_empty 等价于 ok(data=[], total=None)
    #[test]
    fn prop_ok_empty_equals_ok_none() {
        let response1 = DsqpResponse::ok_empty("select", "test");
        let response2 = DsqpResponse::ok("select", "test", vec![], None);

        prop_assert_eq!(response1.status, response2.status);
        prop_assert_eq!(response1.data.len(), response2.data.len());
        prop_assert_eq!(response1.total, response2.total);
    }
}

// =========================================================================
// 边界条件和特殊情况
// =========================================================================

#[test]
fn ok_with_large_total() {
    // 测试大 total 值（边界情况）
    let large_total = u64::MAX;
    let response = DsqpResponse::ok("select", "big_data", vec![], Some(large_total));

    assert_eq!(response.total, Some(u64::MAX));
    assert_eq!(response.status, "success");
}

#[test]
fn err_empty_message() {
    // 测试空错误消息（边界情况）
    let error = DsqpError {
        code: DsqpErrorCode::InvalidRequest,
        message: String::new(),
        retryable: false,
        suggestion: None,
    };

    let response = DsqpResponse::err("test", "test", error);

    assert_eq!(response.error, Some(String::new()));
    assert_eq!(response.status, "error");
}

#[test]
fn from_error_empty_table_name() {
    // 测试空表名的 from_error（边界情况）
    let pks_error = PksError::TableNotFound(String::new());

    let response = DsqpResponse::from_error("select", "", &pks_error);

    assert_eq!(response.error_code, Some(DsqpErrorCode::TableNotFound));
    assert_eq!(response.table, "");
}

#[test]
fn ok_with_complex_data() {
    // 测试复杂数据结构的成功响应
    let mut data = vec![];
    let mut complex_row = HashMap::new();
    complex_row.insert("id".into(), json!(1));
    complex_row.insert("nested".into(), json!({"key": "value"}));
    complex_row.insert("array".into(), json!([1, 2, 3]));
    data.push(complex_row);

    let response = DsqpResponse::ok("insert", "complex", data, Some(1));

    assert_eq!(response.data.len(), 1);
    assert_eq!(response.data[0]["id"], 1);
    assert_eq!(response.data[0]["nested"]["key"], "value");
    assert_eq!(response.data[0]["array"][0], 1);
}