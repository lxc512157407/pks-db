//! response_error.rs 专项覆盖测试
//!
//! 覆盖目标：DsqpError 的 new / with_detail / with_suggestion / retryable / Display
//! 以及 DsqpSuggestion 的构造和 serde 往返。

use pks_db::protocol::response_error::{DsqpError, DsqpSuggestion};
use pks_db::protocol::response_error_code::DsqpErrorCode;
use serde_json::json;

// ─── DsqpError::new ───

#[test]
fn dsqp_error_new_creates_basic_error() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "table users not found");
    assert_eq!(err.code, DsqpErrorCode::TableNotFound);
    assert_eq!(err.message, "table users not found");
    assert!(err.detail.is_none(), "new 不应设置 detail");
    assert!(err.suggestion.is_none(), "new 不应设置 suggestion");
}

#[test]
fn dsqp_error_new_accepts_string() {
    let msg = String::from("field missing");
    let err = DsqpError::new(DsqpErrorCode::FieldNotFound, msg);
    assert_eq!(err.message, "field missing");
}

// ─── DsqpError::with_detail ───

#[test]
fn dsqp_error_with_detail_sets_detail() {
    let detail = json!({"field": "age", "expected": "i32"});
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidType,
        "type mismatch",
        detail.clone(),
    );
    assert_eq!(err.code, DsqpErrorCode::InvalidType);
    assert_eq!(err.detail, Some(detail));
    assert!(err.suggestion.is_none(), "with_detail 不应设置 suggestion");
}

// ─── DsqpError::with_suggestion ───

#[test]
fn dsqp_error_with_suggestion_sets_suggestion() {
    let suggestion = DsqpSuggestion {
        message: "Use INSERT instead".into(),
        corrected_query: Some(json!({"op": "insert", "table": "users"})),
    };
    let err = DsqpError::with_suggestion(
        DsqpErrorCode::OperationNotSupported,
        "UPDATE not supported",
        suggestion,
    );
    assert_eq!(err.code, DsqpErrorCode::OperationNotSupported);
    assert!(err.detail.is_none());
    assert!(err.suggestion.is_some());
    let s = err.suggestion.as_ref().unwrap();
    assert_eq!(s.message, "Use INSERT instead");
    assert!(s.corrected_query.is_some());
}

#[test]
fn dsqp_error_with_suggestion_no_corrected_query() {
    let suggestion = DsqpSuggestion {
        message: "Check your syntax".into(),
        corrected_query: None,
    };
    let err = DsqpError::with_suggestion(
        DsqpErrorCode::InvalidRequest,
        "bad request",
        suggestion,
    );
    let s = err.suggestion.as_ref().unwrap();
    assert!(s.corrected_query.is_none());
}

// ─── retryable ───

#[test]
fn dsqp_error_retryable_returns_true_for_retryable_codes() {
    let codes = [
        DsqpErrorCode::ConfirmRequired,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
    ];
    for code in codes {
        let err = DsqpError::new(code.clone(), "test");
        assert!(err.retryable(), "{:?} 应为可重试", code);
    }
}

#[test]
fn dsqp_error_retryable_returns_false_for_non_retryable_codes() {
    let codes = [
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::FieldNotFound,
        DsqpErrorCode::OperationNotSupported,
        DsqpErrorCode::InvalidFilter,
        DsqpErrorCode::InvalidType,
        DsqpErrorCode::MissingRequired,
        DsqpErrorCode::DuplicateKey,
        DsqpErrorCode::NotFound,
        DsqpErrorCode::InvalidRequest,
        DsqpErrorCode::CapacityExceeded,
        DsqpErrorCode::ForeignKeyViolation,
        DsqpErrorCode::NotNullViolation,
        DsqpErrorCode::TransactionNotFound,
        DsqpErrorCode::ActionNotAllowed,
        DsqpErrorCode::SsrfBlocked,
        DsqpErrorCode::BatchLimitExceeded,
        DsqpErrorCode::VectorDimLimit,
        DsqpErrorCode::ResultTruncated,
        DsqpErrorCode::NotSupported,
        DsqpErrorCode::InternalError,
    ];
    for code in codes {
        let err = DsqpError::new(code.clone(), "test");
        assert!(!err.retryable(), "{:?} 不应为可重试", code);
    }
}

// ─── Display ───

#[test]
fn dsqp_error_display_formats_code_and_message() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "users table missing");
    let display = format!("{err}");
    assert!(
        display.contains("TABLE_NOT_FOUND"),
        "Display 应包含错误码字符串: {display}"
    );
    assert!(
        display.contains("users table missing"),
        "Display 应包含消息: {display}"
    );
}

// ─── Serde 往返 ───

#[test]
fn dsqp_error_serde_roundtrip_with_detail() {
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidType,
        "type error",
        json!({"got": "string", "want": "int"}),
    );
    let json_str = serde_json::to_string(&err).unwrap();
    let deserialized: DsqpError = serde_json::from_str(&json_str).unwrap();
    assert_eq!(deserialized.code, DsqpErrorCode::InvalidType);
    assert_eq!(deserialized.message, "type error");
    assert!(deserialized.detail.is_some());
}

#[test]
fn dsqp_error_serde_roundtrip_with_suggestion() {
    let suggestion = DsqpSuggestion {
        message: "fix it".into(),
        corrected_query: Some(json!({"op": "select"})),
    };
    let err = DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "bad", suggestion);
    let json_str = serde_json::to_string(&err).unwrap();
    let deserialized: DsqpError = serde_json::from_str(&json_str).unwrap();
    assert!(deserialized.suggestion.is_some());
    let s = deserialized.suggestion.as_ref().unwrap();
    assert_eq!(s.message, "fix it");
}

#[test]
fn dsqp_error_serde_omits_none_fields() {
    let err = DsqpError::new(DsqpErrorCode::NotFound, "not found");
    let json_str = serde_json::to_string(&err).unwrap();
    assert!(
        !json_str.contains("detail"),
        "None detail 应被 skip: {json_str}"
    );
    assert!(
        !json_str.contains("suggestion"),
        "None suggestion 应被 skip: {json_str}"
    );
}

#[test]
fn dsqp_suggestion_serde_roundtrip() {
    let s = DsqpSuggestion {
        message: "hello".into(),
        corrected_query: Some(json!({"a": 1})),
    };
    let json_str = serde_json::to_string(&s).unwrap();
    let deserialized: DsqpSuggestion = serde_json::from_str(&json_str).unwrap();
    assert_eq!(deserialized.message, "hello");
    assert!(deserialized.corrected_query.is_some());
}

#[test]
fn dsqp_suggestion_serde_omits_none_corrected_query() {
    let s = DsqpSuggestion {
        message: "no fix".into(),
        corrected_query: None,
    };
    let json_str = serde_json::to_string(&s).unwrap();
    assert!(
        !json_str.contains("corrected_query"),
        "None corrected_query 应被 skip: {json_str}"
    );
}
