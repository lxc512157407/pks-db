//! DSQP 错误系统边界值测试
use pks_db::protocol::{DsqpError, DsqpErrorCode, DsqpSuggestion};

// ========================================================================
// DsqpErrorCode 边界测试 - as_str()
// ========================================================================

/// 4xx 客户端错误码 as_str 输出正确的 SCREAMING_SNAKE_CASE
#[test]
fn error_code_as_str_4xx_variants_correct() {
    assert_eq!(DsqpErrorCode::TableNotFound.as_str(), "TABLE_NOT_FOUND");
    assert_eq!(DsqpErrorCode::FieldNotFound.as_str(), "FIELD_NOT_FOUND");
    assert_eq!(
        DsqpErrorCode::OperationNotSupported.as_str(),
        "OPERATION_NOT_SUPPORTED"
    );
    assert_eq!(DsqpErrorCode::InvalidFilter.as_str(), "INVALID_FILTER");
    assert_eq!(DsqpErrorCode::InvalidType.as_str(), "INVALID_TYPE");
    assert_eq!(DsqpErrorCode::MissingRequired.as_str(), "MISSING_REQUIRED");
    assert_eq!(DsqpErrorCode::DuplicateKey.as_str(), "DUPLICATE_KEY");
    assert_eq!(DsqpErrorCode::NotFound.as_str(), "NOT_FOUND");
    assert_eq!(DsqpErrorCode::InvalidRequest.as_str(), "INVALID_REQUEST");
    assert_eq!(
        DsqpErrorCode::CapacityExceeded.as_str(),
        "CAPACITY_EXCEEDED"
    );
    assert_eq!(
        DsqpErrorCode::ForeignKeyViolation.as_str(),
        "FOREIGN_KEY_VIOLATION"
    );
    assert_eq!(
        DsqpErrorCode::NotNullViolation.as_str(),
        "NOT_NULL_VIOLATION"
    );
    assert_eq!(
        DsqpErrorCode::TransactionNotFound.as_str(),
        "TRANSACTION_NOT_FOUND"
    );
    assert_eq!(
        DsqpErrorCode::TransactionConflict.as_str(),
        "TRANSACTION_CONFLICT"
    );
    assert_eq!(
        DsqpErrorCode::TransactionTimeout.as_str(),
        "TRANSACTION_TIMEOUT"
    );
    assert_eq!(
        DsqpErrorCode::ActionNotAllowed.as_str(),
        "ACTION_NOT_ALLOWED"
    );
    assert_eq!(DsqpErrorCode::SsrfBlocked.as_str(), "SSRF_BLOCKED");
    assert_eq!(DsqpErrorCode::ConfirmRequired.as_str(), "CONFIRM_REQUIRED");
    assert_eq!(
        DsqpErrorCode::BatchLimitExceeded.as_str(),
        "BATCH_LIMIT_EXCEEDED"
    );
    assert_eq!(DsqpErrorCode::VectorDimLimit.as_str(), "VECTOR_DIM_LIMIT");
    assert_eq!(DsqpErrorCode::ResultTruncated.as_str(), "RESULT_TRUNCATED");
    assert_eq!(DsqpErrorCode::RateLimited.as_str(), "RATE_LIMITED");
    assert_eq!(DsqpErrorCode::NotSupported.as_str(), "NOT_SUPPORTED");
}

/// 5xx 服务端错误码 as_str 输出正确的 SCREAMING_SNAKE_CASE
#[test]
fn error_code_as_str_5xx_variants_correct() {
    assert_eq!(DsqpErrorCode::EngineError.as_str(), "ENGINE_ERROR");
    assert_eq!(DsqpErrorCode::Timeout.as_str(), "TIMEOUT");
    assert_eq!(
        DsqpErrorCode::ServiceUnavailable.as_str(),
        "SERVICE_UNAVAILABLE"
    );
    assert_eq!(DsqpErrorCode::CacheStale.as_str(), "CACHE_STALE");
    assert_eq!(DsqpErrorCode::InternalError.as_str(), "INTERNAL_ERROR");
}

/// Unknown 变体 as_str 返回原始字符串
#[test]
fn error_code_as_str_unknown_returns_original() {
    let code = DsqpErrorCode::Unknown("CUSTOM_CODE".to_string());
    assert_eq!(code.as_str(), "CUSTOM_CODE");
}

/// Unknown 空字符串边界
#[test]
fn error_code_as_str_unknown_empty_string() {
    let code = DsqpErrorCode::Unknown("".to_string());
    assert_eq!(code.as_str(), "");
}

// ========================================================================
// DsqpErrorCode 边界测试 - retryable()
// ========================================================================

/// 可重试错误码 retryable 返回 true
#[test]
fn error_code_retryable_variants_return_true() {
    assert!(DsqpErrorCode::ConfirmRequired.retryable());
    assert!(DsqpErrorCode::EngineError.retryable());
    assert!(DsqpErrorCode::Timeout.retryable());
    assert!(DsqpErrorCode::ServiceUnavailable.retryable());
    assert!(DsqpErrorCode::CacheStale.retryable());
    assert!(DsqpErrorCode::RateLimited.retryable());
    assert!(DsqpErrorCode::TransactionConflict.retryable());
    assert!(DsqpErrorCode::TransactionTimeout.retryable());
}

/// 不可重试的 4xx 错误码 retryable 返回 false
#[test]
fn error_code_retryable_4xx_non_retryable_return_false() {
    assert!(!DsqpErrorCode::TableNotFound.retryable());
    assert!(!DsqpErrorCode::FieldNotFound.retryable());
    assert!(!DsqpErrorCode::OperationNotSupported.retryable());
    assert!(!DsqpErrorCode::InvalidFilter.retryable());
    assert!(!DsqpErrorCode::InvalidType.retryable());
    assert!(!DsqpErrorCode::MissingRequired.retryable());
    assert!(!DsqpErrorCode::DuplicateKey.retryable());
    assert!(!DsqpErrorCode::NotFound.retryable());
    assert!(!DsqpErrorCode::InvalidRequest.retryable());
    assert!(!DsqpErrorCode::CapacityExceeded.retryable());
    assert!(!DsqpErrorCode::ForeignKeyViolation.retryable());
    assert!(!DsqpErrorCode::NotNullViolation.retryable());
    assert!(!DsqpErrorCode::TransactionNotFound.retryable());
    assert!(!DsqpErrorCode::ActionNotAllowed.retryable());
    assert!(!DsqpErrorCode::SsrfBlocked.retryable());
    assert!(!DsqpErrorCode::BatchLimitExceeded.retryable());
    assert!(!DsqpErrorCode::VectorDimLimit.retryable());
    assert!(!DsqpErrorCode::ResultTruncated.retryable());
    assert!(!DsqpErrorCode::NotSupported.retryable());
}

/// 不可重试的 5xx 错误码 retryable 返回 false
#[test]
fn error_code_retryable_5xx_non_retryable_return_false() {
    assert!(!DsqpErrorCode::InternalError.retryable());
}

/// Unknown 变体 retryable 返回 false
#[test]
fn error_code_retryable_unknown_returns_false() {
    let code = DsqpErrorCode::Unknown("CUSTOM_CODE".to_string());
    assert!(!code.retryable());
}

// ========================================================================
// DsqpErrorCode 边界测试 - serde 序列化
// ========================================================================

/// 序列化变体为正确的 SCREAMING_SNAKE_CASE 字符串
#[test]
fn error_code_serialize_to_correct_string() {
    let code = DsqpErrorCode::TableNotFound;
    let serialized = serde_json::to_string(&code).unwrap();
    assert_eq!(serialized, "\"TABLE_NOT_FOUND\"");
}

/// 序列化 Unknown 变体为原始字符串
#[test]
fn error_code_serialize_unknown_to_original_string() {
    let code = DsqpErrorCode::Unknown("NEW_ERROR_CODE".to_string());
    let serialized = serde_json::to_string(&code).unwrap();
    assert_eq!(serialized, "\"NEW_ERROR_CODE\"");
}

// ========================================================================
// DsqpErrorCode 边界测试 - serde 反序列化
// ========================================================================

/// 反序列化已知 SCREAMING_SNAKE_CASE 字符串为正确变体
#[test]
fn error_code_deserialize_known_screaming_snake_case() {
    let deserialized: DsqpErrorCode = serde_json::from_str("\"TABLE_NOT_FOUND\"").unwrap();
    assert_eq!(deserialized, DsqpErrorCode::TableNotFound);
}

/// 反序列化未知字符串为 Unknown 变体并保留原值
#[test]
fn error_code_deserialize_unknown_string_preserves_value() {
    let deserialized: DsqpErrorCode = serde_json::from_str("\"FUTURE_ERROR_CODE\"").unwrap();
    match deserialized {
        DsqpErrorCode::Unknown(s) => assert_eq!(s, "FUTURE_ERROR_CODE"),
        _ => panic!("应为 Unknown 变体"),
    }
}

/// 反序列化向后兼容旧的 snake_case 命名
#[test]
fn error_code_deserialize_backward_compatible_snake_case() {
    let deserialized: DsqpErrorCode = serde_json::from_str("\"table_not_found\"").unwrap();
    assert_eq!(deserialized, DsqpErrorCode::TableNotFound);
}

/// 反序列化向后兼容旧的 PascalCase 命名
#[test]
fn error_code_deserialize_backward_compatible_pascal_case() {
    let deserialized: DsqpErrorCode = serde_json::from_str("\"TableNotFound\"").unwrap();
    assert_eq!(deserialized, DsqpErrorCode::TableNotFound);
}

/// 反序列化空字符串为 Unknown
#[test]
fn error_code_deserialize_empty_string_to_unknown() {
    let deserialized: DsqpErrorCode = serde_json::from_str("\"\"").unwrap();
    match deserialized {
        DsqpErrorCode::Unknown(s) => assert_eq!(s, ""),
        _ => panic!("应为 Unknown 变体"),
    }
}

// ========================================================================
// DsqpError 边界测试 - 构造函数
// ========================================================================

/// new() 创建基础错误，detail 和 suggestion 为 None
#[test]
fn error_new_creates_basic_error_with_none_fields() {
    let code = DsqpErrorCode::TableNotFound;
    let message = "表不存在";

    let error = DsqpError::new(code.clone(), message);

    assert_eq!(error.code, code);
    assert_eq!(error.message, message);
    assert!(error.detail.is_none());
    assert!(error.suggestion.is_none());
}

/// with_detail() 创建携带 detail 值的错误
#[test]
fn error_with_detail_includes_detail_value() {
    let code = DsqpErrorCode::InvalidFilter;
    let message = "过滤条件无效";
    let detail = serde_json::json!({ "field": "status", "reason": "不支持的操作符" });

    let error = DsqpError::with_detail(code.clone(), message, detail.clone());

    assert_eq!(error.code, code);
    assert_eq!(error.detail, Some(detail));
    assert!(error.suggestion.is_none());
}

/// with_suggestion() 创建携带 suggestion 值的错误
#[test]
fn error_with_suggestion_includes_suggestion_value() {
    let code = DsqpErrorCode::InvalidFilter;
    let message = "过滤条件无效";
    let suggestion = DsqpSuggestion {
        message: "请使用支持的操作符".to_string(),
        corrected_query: None,
    };

    let error = DsqpError::with_suggestion(code.clone(), message, suggestion.clone());

    assert_eq!(error.code, code);
    assert!(error.detail.is_none());
    assert!(error.suggestion.is_some());
}

// ========================================================================
// DsqpError 边界测试 - Display
// ========================================================================

/// Display 输出包含错误码和消息
#[test]
fn error_display_contains_code_and_message() {
    let error = DsqpError::new(DsqpErrorCode::TableNotFound, "用户表不存在");
    let display = format!("{}", error);

    assert!(display.contains("TABLE_NOT_FOUND"));
    assert!(display.contains("用户表不存在"));
}

/// 空消息时 Display 仍正确输出
#[test]
fn error_display_empty_message_still_contains_code() {
    let error = DsqpError::new(DsqpErrorCode::InternalError, "");
    let display = format!("{}", error);

    assert!(display.contains("INTERNAL_ERROR"));
}

// ========================================================================
// DsqpError 边界测试 - retryable
// ========================================================================

/// retryable 委托给 code.retryable() - 可重试场景
#[test]
fn error_retryable_delegates_to_code_when_retryable() {
    let error = DsqpError::new(DsqpErrorCode::Timeout, "请求超时");
    assert!(error.retryable());
}

/// retryable 委托给 code.retryable() - 不可重试场景
#[test]
fn error_retryable_delegates_to_code_when_not_retryable() {
    let error = DsqpError::new(DsqpErrorCode::TableNotFound, "表不存在");
    assert!(!error.retryable());
}

// ========================================================================
// DsqpSuggestion 边界测试 - 序列化行为
// ========================================================================

/// 带 corrected_query 的 Suggestion 序列化包含该字段
#[test]
fn suggestion_serialize_with_corrected_query_includes_field() {
    let suggestion = DsqpSuggestion {
        message: "修正列名".to_string(),
        corrected_query: Some(serde_json::json!({ "select": "name" })),
    };

    let serialized = serde_json::to_string(&suggestion).unwrap();

    assert!(serialized.contains("corrected_query"));
    assert!(serialized.contains("select"));
}

/// 不带 corrected_query 的 Suggestion 序列化跳过该字段
#[test]
fn suggestion_serialize_without_corrected_query_skips_field() {
    let suggestion = DsqpSuggestion {
        message: "修正列名".to_string(),
        corrected_query: None,
    };

    let serialized = serde_json::to_string(&suggestion).unwrap();

    assert!(!serialized.contains("corrected_query"));
}

// ========================================================================
// DsqpError 边界测试 - serde roundtrip
// ========================================================================

/// 序列化再反序列化，所有字段保持一致 - 完整错误
#[test]
fn error_serde_roundtrip_preserves_all_fields() {
    let original = DsqpError {
        code: DsqpErrorCode::InvalidFilter,
        message: "过滤条件无效".to_string(),
        detail: Some(serde_json::json!({ "field": "age" })),
        suggestion: Some(DsqpSuggestion {
            message: "请使用数字类型".to_string(),
            corrected_query: Some(serde_json::json!({ "filter": { "age": 25 } })),
        }),
    };

    let serialized = serde_json::to_string(&original).unwrap();
    let deserialized: DsqpError = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.code, original.code);
    assert_eq!(deserialized.message, original.message);
    assert_eq!(deserialized.detail, original.detail);
    assert!(deserialized.suggestion.is_some());
}

/// 序列化再反序列化，最小错误保持一致
#[test]
fn error_serde_roundtrip_minimal_error_preserves_fields() {
    let original = DsqpError::new(DsqpErrorCode::NotFound, "资源不存在");

    let serialized = serde_json::to_string(&original).unwrap();
    let deserialized: DsqpError = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.code, original.code);
    assert_eq!(deserialized.message, original.message);
    assert!(deserialized.detail.is_none());
    assert!(deserialized.suggestion.is_none());
}

/// serde roundtrip 包含 Unknown 错误码
#[test]
fn error_serde_roundtrip_with_unknown_error_code() {
    let original = DsqpError::new(
        DsqpErrorCode::Unknown("NEW_FUTURE_CODE".to_string()),
        "新的错误类型",
    );

    let serialized = serde_json::to_string(&original).unwrap();
    let deserialized: DsqpError = serde_json::from_str(&serialized).unwrap();

    match deserialized.code {
        DsqpErrorCode::Unknown(s) => assert_eq!(s, "NEW_FUTURE_CODE"),
        _ => panic!("应为 Unknown 变体"),
    }
    assert_eq!(deserialized.message, original.message);
}
