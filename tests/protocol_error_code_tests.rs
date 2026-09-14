//! protocol::response_error_code 集成测试
//! 覆盖 storage/protocol/response_error_code.rs：全部 29 个变体的 as_str() + retryable() 臂。
//! 数据驱动（表驱动），确保每个 match 臂都被执行。

use pks_db::protocol::response_error_code::DsqpErrorCode;

/// (变体, as_str 期望, retryable 期望) —— 28 个命名变体。
const OPS: &[(DsqpErrorCode, &str, bool)] = &[
    (DsqpErrorCode::TableNotFound, "TABLE_NOT_FOUND", false),
    (DsqpErrorCode::FieldNotFound, "FIELD_NOT_FOUND", false),
    (
        DsqpErrorCode::OperationNotSupported,
        "OPERATION_NOT_SUPPORTED",
        false,
    ),
    (DsqpErrorCode::InvalidFilter, "INVALID_FILTER", false),
    (DsqpErrorCode::InvalidType, "INVALID_TYPE", false),
    (DsqpErrorCode::MissingRequired, "MISSING_REQUIRED", false),
    (DsqpErrorCode::DuplicateKey, "DUPLICATE_KEY", false),
    (DsqpErrorCode::NotFound, "NOT_FOUND", false),
    (DsqpErrorCode::InvalidRequest, "INVALID_REQUEST", false),
    (DsqpErrorCode::CapacityExceeded, "CAPACITY_EXCEEDED", false),
    (
        DsqpErrorCode::ForeignKeyViolation,
        "FOREIGN_KEY_VIOLATION",
        false,
    ),
    (DsqpErrorCode::NotNullViolation, "NOT_NULL_VIOLATION", false),
    (
        DsqpErrorCode::TransactionNotFound,
        "TRANSACTION_NOT_FOUND",
        false,
    ),
    (
        DsqpErrorCode::TransactionConflict,
        "TRANSACTION_CONFLICT",
        true,
    ),
    (
        DsqpErrorCode::TransactionTimeout,
        "TRANSACTION_TIMEOUT",
        true,
    ),
    (DsqpErrorCode::ActionNotAllowed, "ACTION_NOT_ALLOWED", false),
    (DsqpErrorCode::SsrfBlocked, "SSRF_BLOCKED", false),
    (
        DsqpErrorCode::BatchLimitExceeded,
        "BATCH_LIMIT_EXCEEDED",
        false,
    ),
    (DsqpErrorCode::VectorDimLimit, "VECTOR_DIM_LIMIT", false),
    (DsqpErrorCode::ResultTruncated, "RESULT_TRUNCATED", false),
    (DsqpErrorCode::RateLimited, "RATE_LIMITED", true),
    (DsqpErrorCode::EngineError, "ENGINE_ERROR", true),
    (DsqpErrorCode::Timeout, "TIMEOUT", true),
    (
        DsqpErrorCode::ServiceUnavailable,
        "SERVICE_UNAVAILABLE",
        true,
    ),
    (DsqpErrorCode::CacheStale, "CACHE_STALE", true),
    (DsqpErrorCode::InternalError, "INTERNAL_ERROR", false),

    (
        DsqpErrorCode::MetaWhyRequired,
        "META_WHY_REQUIRED",
        false,
    ),
    (
        DsqpErrorCode::IntentMismatch,
        "INTENT_MISMATCH",
        false,
    ),
    (
        DsqpErrorCode::ApprovalRequired,
        "APPROVAL_REQUIRED",
        false,
    ),
    (
        DsqpErrorCode::ConfirmInvalid,
        "CONFIRM_INVALID",
        false,
    ),];

#[test]
fn each_named_variant_maps_to_expected_str_and_retryability() {
    // Act & Assert：每个 as_str/retryable 臂都被覆盖
    for (code, expect_str, expect_retry) in OPS {
        assert_eq!(code.as_str(), *expect_str);
        assert_eq!(
            code.retryable(),
            *expect_retry,
            "{:?} retryable 不匹配",
            code
        );
    }
    // 守护：变体数变化时此断言会提醒更新表
    assert_eq!(OPS.len(), 30);
}

#[test]
fn unknown_variant_passthrough_string_and_not_retryable() {
    // Arrange
    let u = DsqpErrorCode::Unknown("MY_CUSTOM_CODE".into());

    // Act & Assert：原样返回字符串；不在可重试集合 → false
    assert_eq!(u.as_str(), "MY_CUSTOM_CODE");
    assert!(!u.retryable());
}
