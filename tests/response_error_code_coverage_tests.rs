//! protocol::response_error_code DSQP 标准错误码覆盖测试
//!
//! 覆盖 `src/protocol/response_error_code.rs` 全部 pub API：
//!   - `DsqpErrorCode` 枚举（28 个命名变体 + Unknown(String)）
//!   - `DsqpErrorCode::as_str()` — SCREAMING_SNAKE_CASE 序列化
//!   - `DsqpErrorCode::retryable()` — 可重试性判定
//!   - `Serialize` / `Deserialize` — JSON 往返
//!   - `PartialEq` + `Clone`
//!
//! 覆盖维度：
//!   1. 所有命名变体构造 + as_str() 映射验证
//!   2. Unknown 变体保全原始字符串
//!   3. retryable() 期望值
//!   4. serde_json 往返：已知错误码字符串 ↔ DsqpErrorCode
//!   5. serde_json 往返：Unknown 保留原值
//!   6. serde_json 往返：旧命名兼容（snake_case / PascalCase）
//!   7. Clone + PartialEq

use pks_db::protocol::DsqpErrorCode;
use serde_json;

// =============================================================================
// 一、变体构造 + as_str()
// =============================================================================

/// 全部 28 个命名变体可构造，且 as_str() 返回正确 SCREAMING_SNAKE_CASE。
#[test]
fn all_variants_construct_and_as_str() {
    let cases = [
        (DsqpErrorCode::TableNotFound, "TABLE_NOT_FOUND"),
        (DsqpErrorCode::FieldNotFound, "FIELD_NOT_FOUND"),
        (DsqpErrorCode::OperationNotSupported, "OPERATION_NOT_SUPPORTED"),
        (DsqpErrorCode::InvalidFilter, "INVALID_FILTER"),
        (DsqpErrorCode::InvalidType, "INVALID_TYPE"),
        (DsqpErrorCode::MissingRequired, "MISSING_REQUIRED"),
        (DsqpErrorCode::DuplicateKey, "DUPLICATE_KEY"),
        (DsqpErrorCode::NotFound, "NOT_FOUND"),
        (DsqpErrorCode::InvalidRequest, "INVALID_REQUEST"),
        (DsqpErrorCode::CapacityExceeded, "CAPACITY_EXCEEDED"),
        (DsqpErrorCode::ForeignKeyViolation, "FOREIGN_KEY_VIOLATION"),
        (DsqpErrorCode::NotNullViolation, "NOT_NULL_VIOLATION"),
        (DsqpErrorCode::TransactionNotFound, "TRANSACTION_NOT_FOUND"),
        (DsqpErrorCode::TransactionConflict, "TRANSACTION_CONFLICT"),
        (DsqpErrorCode::TransactionTimeout, "TRANSACTION_TIMEOUT"),
        (DsqpErrorCode::ActionNotAllowed, "ACTION_NOT_ALLOWED"),
        (DsqpErrorCode::SsrfBlocked, "SSRF_BLOCKED"),
        (DsqpErrorCode::ConfirmRequired, "CONFIRM_REQUIRED"),
        (DsqpErrorCode::BatchLimitExceeded, "BATCH_LIMIT_EXCEEDED"),
        (DsqpErrorCode::VectorDimLimit, "VECTOR_DIM_LIMIT"),
        (DsqpErrorCode::ResultTruncated, "RESULT_TRUNCATED"),
        (DsqpErrorCode::RateLimited, "RATE_LIMITED"),
        (DsqpErrorCode::NotSupported, "NOT_SUPPORTED"),
        (DsqpErrorCode::EngineError, "ENGINE_ERROR"),
        (DsqpErrorCode::Timeout, "TIMEOUT"),
        (DsqpErrorCode::ServiceUnavailable, "SERVICE_UNAVAILABLE"),
        (DsqpErrorCode::CacheStale, "CACHE_STALE"),
        (DsqpErrorCode::InternalError, "INTERNAL_ERROR"),
    ];
    for (variant, expected) in cases {
        assert_eq!(
            variant.as_str(),
            expected,
            "as_str() 不匹配: {:?}",
            variant
        );
    }
}

/// Unknown 变体保留原始字符串。
#[test]
fn unknown_preserves_custom_string() {
    let err = DsqpErrorCode::Unknown("FUTURE_NEW_CODE".to_string());
    assert_eq!(err.as_str(), "FUTURE_NEW_CODE");
}

// =============================================================================
// 二、retryable()
// =============================================================================

/// 期望可重试的错误码应返回 true。
#[test]
fn retryable_expected_true_variants() {
    assert!(DsqpErrorCode::ConfirmRequired.retryable());
    assert!(DsqpErrorCode::EngineError.retryable());
    assert!(DsqpErrorCode::Timeout.retryable());
    assert!(DsqpErrorCode::ServiceUnavailable.retryable());
    assert!(DsqpErrorCode::CacheStale.retryable());
    assert!(DsqpErrorCode::RateLimited.retryable());
    assert!(DsqpErrorCode::TransactionConflict.retryable());
    assert!(DsqpErrorCode::TransactionTimeout.retryable());
}

/// 期望不可重试的错误码应返回 false。
#[test]
fn retryable_expected_false_variants() {
    assert!(!DsqpErrorCode::TableNotFound.retryable());
    assert!(!DsqpErrorCode::InvalidFilter.retryable());
    assert!(!DsqpErrorCode::InvalidRequest.retryable());
    assert!(!DsqpErrorCode::InternalError.retryable());
    assert!(!DsqpErrorCode::DuplicateKey.retryable());
    assert!(!DsqpErrorCode::SsrfBlocked.retryable());
}

/// Unknown 变体不可重试。
#[test]
fn retryable_unknown_is_false() {
    assert!(!DsqpErrorCode::Unknown("X".to_string()).retryable());
}

// =============================================================================
// 三、Clone + PartialEq
// =============================================================================

/// Clone 保持相等。
#[test]
fn clone_preserves_equality() {
    let original = DsqpErrorCode::Timeout;
    let cloned = original.clone();
    assert_eq!(original, cloned);
}

/// 不同变体不相等。
#[test]
fn partial_eq_different_variants_not_equal() {
    assert_ne!(DsqpErrorCode::Timeout, DsqpErrorCode::InternalError);
    assert_ne!(DsqpErrorCode::TableNotFound, DsqpErrorCode::FieldNotFound);
}

/// Unknown 带不同字符串不相等。
#[test]
fn partial_eq_unknown_different_strings_not_equal() {
    assert_ne!(
        DsqpErrorCode::Unknown("A".to_string()),
        DsqpErrorCode::Unknown("B".to_string())
    );
}

/// Unknown 带相同字符串相等。
#[test]
fn partial_eq_unknown_same_string_equal() {
    assert_eq!(
        DsqpErrorCode::Unknown("SAME".to_string()),
        DsqpErrorCode::Unknown("SAME".to_string())
    );
}

// =============================================================================
// 四、serde JSON 往返
// =============================================================================

/// 已知错误码 ↔ JSON 字符串 ↔ DsqpErrorCode 完整往返。
#[test]
fn serialize_deserialize_roundtrip_known_code() {
    let code = DsqpErrorCode::DuplicateKey;
    let json = serde_json::to_string(&code).expect("序列化失败");
    assert_eq!(json, r#""DUPLICATE_KEY""#);
    let back: DsqpErrorCode = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(code, back);
}

/// 多个错误码往返。
#[test]
fn serialize_deserialize_roundtrip_multiple_codes() {
    for code in [
        DsqpErrorCode::Timeout,
        DsqpErrorCode::InternalError,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::InvalidType,
    ] {
        let json = serde_json::to_string(&code).expect("序列化失败");
        let back: DsqpErrorCode = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(code, back);
    }
}

/// Unknown ↔ JSON 往返保留原字符串。
#[test]
fn serialize_deserialize_roundtrip_unknown_preserves_value() {
    let code = DsqpErrorCode::Unknown("CUSTOM_2026".to_string());
    let json = serde_json::to_string(&code).expect("序列化失败");
    assert_eq!(json, r#""CUSTOM_2026""#);
    let back: DsqpErrorCode = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(
        back.as_str(),
        "CUSTOM_2026",
        "Unknown 往返应保留原值"
    );
}

// =============================================================================
// 五、serde 旧命名兼容
// =============================================================================

/// snake_case 兼容反序列化。
#[test]
fn deserialize_from_snake_case() {
    let code: DsqpErrorCode = serde_json::from_str(r#""table_not_found""#).expect("snake_case 应兼容");
    assert_eq!(code, DsqpErrorCode::TableNotFound);
}

/// PascalCase 兼容反序列化。
#[test]
fn deserialize_from_pascal_case() {
    let code: DsqpErrorCode = serde_json::from_str(r#""UniqueViolation""#).expect("PascalCase alias 应兼容");
    assert_eq!(code, DsqpErrorCode::DuplicateKey); // PascalCase alias is "UniqueViolation"
}

/// 未知旧字符串反序列化 → Unknown 变体。
#[test]
fn deserialize_unknown_string_to_unknown_variant() {
    let code: DsqpErrorCode = serde_json::from_str(r#""totally_new_error""#).expect("未知码应反序列化");
    match code {
        DsqpErrorCode::Unknown(s) => assert_eq!(s, "totally_new_error"),
        other => panic!("应反序列化为 Unknown, 实际: {:?}", other),
    }
}
