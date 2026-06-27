//! protocol/response_error.rs 覆盖率驱动测试
//!
//! 测试目标：DsqpSuggestion + DsqpError 结构体及所有方法
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::protocol::response_error::{DsqpError, DsqpSuggestion};
use pks_db::protocol::response_error_code::DsqpErrorCode;
use serde_json::json;

// ========================================================================
// DsqpSuggestion 测试
// ========================================================================

/// 创建仅含 message 的 suggestion
#[test]
fn dsqp_suggestion_new_message_only() {
    // Arrange
    let suggestion = DsqpSuggestion {
        message: "try reducing batch size".to_string(),
        corrected_query: None,
    };

    // Assert
    assert_eq!(suggestion.message, "try reducing batch size");
    assert!(suggestion.corrected_query.is_none());
    assert_eq!(
        format!("{:?}", suggestion),
        "DsqpSuggestion { message: \"try reducing batch size\", corrected_query: None }"
    );
}

/// 创建含 message + corrected_query 的 suggestion
#[test]
fn dsqp_suggestion_new_with_corrected_query() {
    // Arrange
    let corrected_json = json!({"operation": "search", "limit": 10});
    let suggestion = DsqpSuggestion {
        message: "filter exceeds capacity".to_string(),
        corrected_query: Some(corrected_json.clone()),
    };

    // Assert
    assert_eq!(suggestion.message, "filter exceeds capacity");
    assert_eq!(
        suggestion.corrected_query.as_ref().unwrap(),
        &json!({"operation": "search", "limit": 10})
    );
}

/// serde 序列化 roundtrip（corrected_query = None）
#[test]
fn dsqp_suggestion_serde_roundtrip_none_query() {
    // Arrange
    let suggestion = DsqpSuggestion {
        message: "connection timeout".to_string(),
        corrected_query: None,
    };

    // Act
    let json = serde_json::to_value(&suggestion).expect("序列化失败");

    // Assert
    assert_eq!(json["message"], "connection timeout");
    assert!(json["corrected_query"].is_null());
}

/// serde 序列化 roundtrip（corrected_query = Some）
#[test]
fn dsqp_suggestion_serde_roundtrip_some_query() {
    // Arrange
    let corrected_json = json!({"action": "retry", "delay_ms": 1000});
    let suggestion = DsqpSuggestion {
        message: "index out of bounds".to_string(),
        corrected_query: Some(corrected_json.clone()),
    };

    // Act
    let json = serde_json::to_value(&suggestion).expect("序列化失败");

    // Assert
    assert_eq!(json["message"], "index out of bounds");
    assert_eq!(json["corrected_query"]["action"], "retry");
    assert_eq!(json["corrected_query"]["delay_ms"], 1000);
}

// ========================================================================
// DsqpError 测试
// ========================================================================

/// new() 构造基础错误
#[test]
fn dsqp_error_new_basic() {
    // Arrange
    let error = DsqpError::new(DsqpErrorCode::InternalError, "disk full");

    // Assert
    assert_eq!(error.code, DsqpErrorCode::InternalError);
    assert_eq!(error.message, "disk full");
    assert!(error.detail.is_none());
    assert!(error.suggestion.is_none());
}

/// with_detail() 携带详情构造
#[test]
fn dsqp_error_with_detail() {
    // Arrange
    let detail = json!({"row": 42, "column": "name"});
    let error = DsqpError::with_detail(
        DsqpErrorCode::InvalidFilter,
        "unknown field 'age'",
        detail.clone(),
    );

    // Assert
    assert_eq!(error.code, DsqpErrorCode::InvalidFilter);
    assert_eq!(error.message, "unknown field 'age'");
    assert_eq!(error.detail.as_ref().unwrap(), &detail);
    assert!(error.suggestion.is_none());
}

/// with_suggestion() 携带修正建议构造
#[test]
fn dsqp_error_with_suggestion() {
    // Arrange
    let suggestion = DsqpSuggestion {
        message: "add LIMIT clause".to_string(),
        corrected_query: Some(json!({"query": "SELECT * FROM t WHERE id=1", "limit": 100})),
    };
    let error = DsqpError::with_suggestion(
        DsqpErrorCode::BatchLimitExceeded,
        "result set too large",
        suggestion.clone(),
    );

    // Assert
    assert_eq!(error.code, DsqpErrorCode::BatchLimitExceeded);
    assert_eq!(error.message, "result set too large");
    assert!(error.detail.is_none());
    let sug = error.suggestion.as_ref().expect("suggestion 缺失");
    assert_eq!(sug.message, "add LIMIT clause");
    assert_eq!(
        sug.corrected_query.as_ref().unwrap()["query"],
        "SELECT * FROM t WHERE id=1"
    );
    assert_eq!(sug.corrected_query.as_ref().unwrap()["limit"], 100);
}

/// retryable() 可重试错误码返回 true
#[test]
fn dsqp_error_retryable_true() {
    // Arrange
    let error = DsqpError::new(DsqpErrorCode::Timeout, "connection timed out");

    // Act
    let retryable = error.retryable();

    // Assert
    assert!(retryable, "Timeout 应可重试");
}

/// retryable() 不可重试错误码返回 false
#[test]
fn dsqp_error_retryable_false() {
    // Arrange
    let error = DsqpError::new(
        DsqpErrorCode::TableNotFound,
        "relation 'users' does not exist",
    );

    // Act
    let retryable = error.retryable();

    // Assert
    assert!(!retryable, "TableNotFound 应不可重试");
}

/// Display 格式化输出
#[test]
fn dsqp_error_display_format() {
    // Arrange
    let error = DsqpError::new(DsqpErrorCode::DuplicateKey, "violates unique constraint");

    // Act
    let display = format!("{}", error);

    // Assert
    assert_eq!(display, "DUPLICATE_KEY: violates unique constraint");
}

/// serde 序列化 roundtrip（基础错误，无 detail/suggestion）
#[test]
fn dsqp_error_serde_roundtrip_basic() {
    // Arrange
    let error = DsqpError::new(DsqpErrorCode::ServiceUnavailable, "backend pool exhausted");

    // Act
    let json = serde_json::to_value(&error).expect("序列化失败");
    let restored: DsqpError = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.code, DsqpErrorCode::ServiceUnavailable);
    assert_eq!(restored.message, "backend pool exhausted");
    assert!(restored.detail.is_none());
    assert!(restored.suggestion.is_none());
}

/// serde 序列化 roundtrip（含 detail）
#[test]
fn dsqp_error_serde_roundtrip_with_detail() {
    // Arrange
    let detail = json!({"constraint": "CHECK (x > 0)", "name": "positive_price"});
    let error = DsqpError::with_detail(
        DsqpErrorCode::MissingRequired,
        "null value in column 'key'",
        detail.clone(),
    );

    // Act
    let json = serde_json::to_value(&error).expect("序列化失败");
    let restored: DsqpError = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.code, DsqpErrorCode::MissingRequired);
    assert_eq!(restored.message, "null value in column 'key'");
    assert_eq!(restored.detail.as_ref().unwrap(), &detail);
    assert!(restored.suggestion.is_none());
}

/// serde 序列化 roundtrip（含 suggestion）
#[test]
fn dsqp_error_serde_roundtrip_with_suggestion() {
    // Arrange
    let suggestion = DsqpSuggestion {
        message: "consider adding an index".to_string(),
        corrected_query: Some(json!({"index": "idx_users_email", "using": "btree"})),
    };
    let error = DsqpError::with_suggestion(
        DsqpErrorCode::ActionNotAllowed,
        "permission denied for relation",
        suggestion.clone(),
    );

    // Act
    let json = serde_json::to_value(&error).expect("序列化失败");
    let restored: DsqpError = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.code, DsqpErrorCode::ActionNotAllowed);
    assert_eq!(restored.message, "permission denied for relation");
    assert!(restored.detail.is_none());
    let sug = restored.suggestion.as_ref().expect("suggestion 缺失");
    assert_eq!(sug.message, "consider adding an index");
    assert_eq!(
        sug.corrected_query.as_ref().unwrap()["index"],
        "idx_users_email"
    );
    assert_eq!(sug.corrected_query.as_ref().unwrap()["using"], "btree");
}

/// retryable() 覆盖所有 8 种可重试错误码
#[test]
fn dsqp_error_retryable_all_codes() {
    // 可重试的错误码（来自 DsqpErrorCode::retryable()）
    let retryable_codes = [
        DsqpErrorCode::ConfirmRequired,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
    ];

    for code in &retryable_codes {
        // Arrange
        let error = DsqpError::new(code.clone(), "test retryable");

        // Act & Assert
        assert!(error.retryable(), "{:?} 应可重试", code.as_str());
    }

    // 不可重试的错误码（不在 retryable() 列表中）
    let non_retryable_codes = [
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::InvalidFilter,
        DsqpErrorCode::InvalidRequest,
        DsqpErrorCode::NotFound,
    ];

    for code in &non_retryable_codes {
        // Arrange
        let error = DsqpError::new(code.clone(), "test non-retryable");

        // Act & Assert
        assert!(!error.retryable(), "{:?} 应不可重试", code.as_str());
    }
}

// ========================================================================
// Clone / Debug 覆盖测试
// ========================================================================

/// DsqpSuggestion clone 保持字段值一致
#[test]
fn dsqp_suggestion_clone_preserves_fields() {
    // Arrange
    let original = DsqpSuggestion {
        message: "clone me".to_string(),
        corrected_query: Some(json!({"key": "value"})),
    };

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned.message, "clone me");
    assert_eq!(cloned.corrected_query.as_ref().unwrap()["key"], "value");
}

/// DsqpSuggestion clone（None corrected_query）
#[test]
fn dsqp_suggestion_clone_none_query() {
    // Arrange
    let original = DsqpSuggestion {
        message: "no query".to_string(),
        corrected_query: None,
    };

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned.message, "no query");
    assert!(cloned.corrected_query.is_none());
}

/// DsqpError clone 保持所有字段值一致
#[test]
fn dsqp_error_clone_preserves_fields() {
    // Arrange
    let suggestion = DsqpSuggestion {
        message: "add index".to_string(),
        corrected_query: None,
    };
    let original =
        DsqpError::with_suggestion(DsqpErrorCode::RateLimited, "too many requests", suggestion);

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned.code, DsqpErrorCode::RateLimited);
    assert_eq!(cloned.message, "too many requests");
    assert!(cloned.detail.is_none());
    assert_eq!(cloned.suggestion.as_ref().unwrap().message, "add index");
}

/// DsqpError debug 输出包含 code、message 和 None 字段
#[test]
fn dsqp_error_debug_format() {
    // Arrange
    let error = DsqpError::new(DsqpErrorCode::Timeout, "timed out");

    // Act
    let debug = format!("{:?}", error);

    // Assert
    // Debug 使用枚举变体名（Timeout），非 as_str() 输出（TIMEOUT）
    assert!(debug.contains("Timeout"), "Debug 应包含错误码变体名");
    assert!(debug.contains("timed out"), "Debug 应包含 message");
    assert!(debug.contains("detail: None"), "Debug 应显示 detail: None");
    assert!(
        debug.contains("suggestion: None"),
        "Debug 应显示 suggestion: None"
    );
}

/// DsqpError debug 输出包含 Some detail
#[test]
fn dsqp_error_debug_format_with_detail() {
    // Arrange
    let detail = json!({"field": "id"});
    let error = DsqpError::with_detail(DsqpErrorCode::MissingRequired, "null", detail);

    // Act
    let debug = format!("{:?}", error);

    // Assert
    // Debug 使用枚举变体名（MissingRequired），非 as_str() 输出（MISSING_REQUIRED）
    assert!(
        debug.contains("MissingRequired"),
        "Debug 应包含错误码变体名"
    );
    assert!(debug.contains("null"), "Debug 应包含 message");
    assert!(debug.contains("detail: Some"), "Debug 应显示 detail: Some");
}
