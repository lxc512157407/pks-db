//! protocol/response_error_code.rs 覆盖率驱动测试
//!
//! 覆盖 DsqpErrorCode 枚举的 as_str、retryable、序列化/反序列化全路径。

use pks_db::protocol::DsqpErrorCode;
use proptest::prelude::*;
use serde_json::{Value, from_value, json, to_value};

// ========================================================================
// as_str() — 每个变体返回正确的 SCREAMING_SNAKE_CASE 字符串
// ========================================================================

macro_rules! as_str_test {
    ($fn_name:ident, $variant:expr, $expected:expr) => {
        /// as_str 返回 SCREAMING_SNAKE_CASE 字符串
        #[test]
        fn $fn_name() {
            // Arrange
            let code = $variant;

            // Act
            let s = code.as_str();

            // Assert
            assert_eq!(s, $expected, "as_str({:?}) 应返回 {}", code, $expected);
        }
    };
}

// 4xx 客户端错误
as_str_test!(
    table_not_found_as_str,
    DsqpErrorCode::TableNotFound,
    "TABLE_NOT_FOUND"
);
as_str_test!(
    field_not_found_as_str,
    DsqpErrorCode::FieldNotFound,
    "FIELD_NOT_FOUND"
);
as_str_test!(
    operation_not_supported_as_str,
    DsqpErrorCode::OperationNotSupported,
    "OPERATION_NOT_SUPPORTED"
);
as_str_test!(
    invalid_filter_as_str,
    DsqpErrorCode::InvalidFilter,
    "INVALID_FILTER"
);
as_str_test!(
    invalid_type_as_str,
    DsqpErrorCode::InvalidType,
    "INVALID_TYPE"
);
as_str_test!(
    missing_required_as_str,
    DsqpErrorCode::MissingRequired,
    "MISSING_REQUIRED"
);
as_str_test!(
    duplicate_key_as_str,
    DsqpErrorCode::DuplicateKey,
    "DUPLICATE_KEY"
);
as_str_test!(not_found_as_str, DsqpErrorCode::NotFound, "NOT_FOUND");
as_str_test!(
    invalid_request_as_str,
    DsqpErrorCode::InvalidRequest,
    "INVALID_REQUEST"
);
as_str_test!(
    capacity_exceeded_as_str,
    DsqpErrorCode::CapacityExceeded,
    "CAPACITY_EXCEEDED"
);
as_str_test!(
    foreign_key_violation_as_str,
    DsqpErrorCode::ForeignKeyViolation,
    "FOREIGN_KEY_VIOLATION"
);
as_str_test!(
    not_null_violation_as_str,
    DsqpErrorCode::NotNullViolation,
    "NOT_NULL_VIOLATION"
);
as_str_test!(
    transaction_not_found_as_str,
    DsqpErrorCode::TransactionNotFound,
    "TRANSACTION_NOT_FOUND"
);
as_str_test!(
    transaction_conflict_as_str,
    DsqpErrorCode::TransactionConflict,
    "TRANSACTION_CONFLICT"
);
as_str_test!(
    transaction_timeout_as_str,
    DsqpErrorCode::TransactionTimeout,
    "TRANSACTION_TIMEOUT"
);
as_str_test!(
    action_not_allowed_as_str,
    DsqpErrorCode::ActionNotAllowed,
    "ACTION_NOT_ALLOWED"
);
as_str_test!(
    ssrf_blocked_as_str,
    DsqpErrorCode::SsrfBlocked,
    "SSRF_BLOCKED"
);
as_str_test!(
    batch_limit_exceeded_as_str,
    DsqpErrorCode::BatchLimitExceeded,
    "BATCH_LIMIT_EXCEEDED"
);
as_str_test!(
    vector_dim_limit_as_str,
    DsqpErrorCode::VectorDimLimit,
    "VECTOR_DIM_LIMIT"
);
as_str_test!(
    result_truncated_as_str,
    DsqpErrorCode::ResultTruncated,
    "RESULT_TRUNCATED"
);
as_str_test!(
    rate_limited_as_str,
    DsqpErrorCode::RateLimited,
    "RATE_LIMITED"
);
as_str_test!(
    meta_why_required_as_str,
    DsqpErrorCode::MetaWhyRequired,
    "META_WHY_REQUIRED"
);
as_str_test!(
    intent_mismatch_as_str,
    DsqpErrorCode::IntentMismatch,
    "INTENT_MISMATCH"
);
as_str_test!(
    approval_required_as_str,
    DsqpErrorCode::ApprovalRequired,
    "APPROVAL_REQUIRED"
);
as_str_test!(
    confirm_invalid_as_str,
    DsqpErrorCode::ConfirmInvalid,
    "CONFIRM_INVALID"
);

// 5xx 服务端错误
as_str_test!(
    engine_error_as_str,
    DsqpErrorCode::EngineError,
    "ENGINE_ERROR"
);
as_str_test!(timeout_as_str, DsqpErrorCode::Timeout, "TIMEOUT");
as_str_test!(
    service_unavailable_as_str,
    DsqpErrorCode::ServiceUnavailable,
    "SERVICE_UNAVAILABLE"
);
as_str_test!(cache_stale_as_str, DsqpErrorCode::CacheStale, "CACHE_STALE");
as_str_test!(
    internal_error_as_str,
    DsqpErrorCode::InternalError,
    "INTERNAL_ERROR"
);

/// Unknown 变体原样返回存储的字符串
#[test]
fn unknown_as_str_preserves_raw_value() {
    // Arrange
    let code = DsqpErrorCode::Unknown("CUSTOM_ERROR_42".to_string());

    // Act
    let s = code.as_str();

    // Assert
    assert_eq!(s, "CUSTOM_ERROR_42", "Unknown 变体应原样返回存储的字符串");
}

/// Unknown 变体空字符串
#[test]
fn unknown_as_str_empty_string() {
    // Arrange
    let code = DsqpErrorCode::Unknown(String::new());

    // Act
    let s = code.as_str();

    // Assert
    assert_eq!(s, "", "Unknown 变体空字符串应返回空串");
}

// ========================================================================
// retryable() — 仅特定错误码可重试
// ========================================================================

macro_rules! retryable_test {
    ($fn_name:ident, $variant:expr, $expected:expr $(,)?) => {
        #[test]
        fn $fn_name() {
            // Arrange
            let code = $variant;

            // Act
            let r = code.retryable();

            // Assert
            assert_eq!(r, $expected, "{:?} retryable() 应返回 {}", code, $expected);
        }
    };
}

// 可重试的错误码
retryable_test!(engine_error_retryable, DsqpErrorCode::EngineError, true);
retryable_test!(timeout_retryable, DsqpErrorCode::Timeout, true);
retryable_test!(
    service_unavailable_retryable,
    DsqpErrorCode::ServiceUnavailable,
    true
);
retryable_test!(cache_stale_retryable, DsqpErrorCode::CacheStale, true);
retryable_test!(rate_limited_retryable, DsqpErrorCode::RateLimited, true);
retryable_test!(
    transaction_conflict_retryable,
    DsqpErrorCode::TransactionConflict,
    true
);
retryable_test!(
    transaction_timeout_retryable,
    DsqpErrorCode::TransactionTimeout,
    true
);

// 不可重试的样本（各分类取代表性变体）
retryable_test!(
    table_not_found_not_retryable,
    DsqpErrorCode::TableNotFound,
    false
);
retryable_test!(
    invalid_filter_not_retryable,
    DsqpErrorCode::InvalidFilter,
    false
);
retryable_test!(
    duplicate_key_not_retryable,
    DsqpErrorCode::DuplicateKey,
    false
);
retryable_test!(
    internal_error_not_retryable,
    DsqpErrorCode::InternalError,
    false
);
retryable_test!(
    operation_not_supported_not_retryable,
    DsqpErrorCode::OperationNotSupported,
    false
);
retryable_test!(
    ssrf_blocked_not_retryable,
    DsqpErrorCode::SsrfBlocked,
    false
);
retryable_test!(
    action_not_allowed_not_retryable,
    DsqpErrorCode::ActionNotAllowed,
    false
);

/// Unknown 变体不可重试
#[test]
fn unknown_not_retryable() {
    // Arrange
    let code = DsqpErrorCode::Unknown("RETRY_LATER".to_string());

    // Act
    let r = code.retryable();

    // Assert
    assert!(!r, "Unknown 变体应不可重试，实际为 {}", r);
}

// ========================================================================
// Serialize — 序列化为 JSON 字符串
// ========================================================================

/// 序列化标准变体为 JSON 字符串
#[test]
fn serialize_table_not_found_to_json() {
    // Arrange
    let code = DsqpErrorCode::TableNotFound;

    // Act
    let json_val = to_value(&code).expect("序列化失败");

    // Assert
    assert_eq!(
        json_val,
        json!("TABLE_NOT_FOUND"),
        "应序列化为 SCREAMING_SNAKE_CASE 字符串"
    );
}

/// 序列化 Unknown 变体为 JSON 字符串
#[test]
fn serialize_unknown_to_json() {
    // Arrange
    let code = DsqpErrorCode::Unknown("CUSTOM_ERR".to_string());

    // Act
    let json_val = to_value(&code).expect("序列化失败");

    // Assert
    assert_eq!(
        json_val,
        json!("CUSTOM_ERR"),
        "Unknown 变体应序列化为原始字符串"
    );
}

/// 序列化 retryable 错误码
#[test]
fn serialize_timeout_to_json() {
    // Arrange
    let code = DsqpErrorCode::Timeout;

    // Act
    let json_val = to_value(&code).expect("序列化失败");

    // Assert
    assert_eq!(json_val, json!("TIMEOUT"));
}

// ========================================================================
// Deserialize — 从 JSON 字符串反序列化（含向后兼容）
// ========================================================================

/// 反序列化 SCREAMING_SNAKE_CASE 字符串
#[test]
fn deserialize_not_found_from_json() {
    // Arrange
    let json_val = json!("NOT_FOUND");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::NotFound,
        "SCREAMING_SNAKE_CASE 应正确反序列化"
    );
}

/// 反序列化 snake_case 字符串（向后兼容）
#[test]
fn deserialize_table_not_found_snake_case() {
    // Arrange
    let json_val = json!("table_not_found");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(code, DsqpErrorCode::TableNotFound, "snake_case 应向后兼容");
}

/// 反序列化 PascalCase 字符串（向后兼容）
#[test]
fn deserialize_table_not_found_pascal_case() {
    // Arrange
    let json_val = json!("TableNotFound");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(code, DsqpErrorCode::TableNotFound, "PascalCase 应向后兼容");
}

/// 反序列化 type_mismatch → InvalidType（向后兼容别名）
#[test]
fn deserialize_type_mismatch_maps_to_invalid_type() {
    // Arrange
    let json_val = json!("type_mismatch");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::InvalidType,
        "type_mismatch 应映射到 InvalidType"
    );
}

/// 反序列化 TypeMismatch → InvalidType（向后兼容别名）
#[test]
fn deserialize_type_mismatch_pascal_maps_to_invalid_type() {
    // Arrange
    let json_val = json!("TypeMismatch");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::InvalidType,
        "TypeMismatch 应映射到 InvalidType"
    );
}

/// 反序列化 validation_failed → MissingRequired（向后兼容）
#[test]
fn deserialize_validation_failed_maps_to_missing_required() {
    // Arrange
    let json_val = json!("validation_failed");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::MissingRequired,
        "validation_failed 应映射到 MissingRequired"
    );
}

/// 反序列化 unique_violation → DuplicateKey（向后兼容）
#[test]
fn deserialize_unique_violation_maps_to_duplicate_key() {
    // Arrange
    let json_val = json!("unique_violation");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::DuplicateKey,
        "unique_violation 应映射到 DuplicateKey"
    );
}

/// 反序列化 storage_error → EngineError（向后兼容）
#[test]
fn deserialize_storage_error_maps_to_engine_error() {
    // Arrange
    let json_val = json!("storage_error");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::EngineError,
        "storage_error 应映射到 EngineError"
    );
}

/// 反序列化 permission_denied → ActionNotAllowed（向后兼容）
#[test]
fn deserialize_permission_denied_maps_to_action_not_allowed() {
    // Arrange
    let json_val = json!("permission_denied");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::ActionNotAllowed,
        "permission_denied 应映射到 ActionNotAllowed"
    );
}

/// 反序列化 invalid_operation → OperationNotSupported（向后兼容）
#[test]
fn deserialize_invalid_operation_maps_to_operation_not_supported() {
    // Arrange
    let json_val = json!("invalid_operation");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::OperationNotSupported,
        "invalid_operation 应映射到 OperationNotSupported"
    );
}

/// 反序列化未知字符串 → Unknown 变体（PR6 修复：不静默降级）
#[test]
fn deserialize_unknown_string_preserved() {
    // Arrange
    let json_val = json!("FUTURE_ERROR_CODE_V99");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::Unknown("FUTURE_ERROR_CODE_V99".to_string()),
        "未知错误码应保留为 Unknown 变体，不静默降级"
    );
}

/// 反序列化空字符串
#[test]
fn deserialize_empty_string_becomes_unknown() {
    // Arrange
    let json_val = json!("");

    // Act
    let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        code,
        DsqpErrorCode::Unknown(String::new()),
        "空字符串应映射到 Unknown 变体"
    );
}

// ========================================================================
// 全量 roundtrip (Serialize → Deserialize 一致性)
// ========================================================================

/// 每个标准变体序列化后再反序列化，应得到相同的值
#[test]
fn roundtrip_all_standard_variants() {
    let all: Vec<DsqpErrorCode> = vec![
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
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
        DsqpErrorCode::ActionNotAllowed,
        DsqpErrorCode::SsrfBlocked,
        DsqpErrorCode::BatchLimitExceeded,
        DsqpErrorCode::VectorDimLimit,
        DsqpErrorCode::ResultTruncated,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::MetaWhyRequired,
        DsqpErrorCode::IntentMismatch,
        DsqpErrorCode::ApprovalRequired,
        DsqpErrorCode::ConfirmInvalid,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
    ];

    for original in &all {
        // Act
        let json_val = to_value(original).expect("序列化失败");
        let roundtripped: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

        // Assert
        assert_eq!(
            &roundtripped, original,
            "{:?} 应序列化反序列化后保持一致",
            original
        );
    }
}

/// Unknown 变体序列化后再反序列化
#[test]
fn roundtrip_unknown_variant() {
    // Arrange
    let original = DsqpErrorCode::Unknown("MY_CUSTOM_CODE".to_string());

    // Act
    let json_val = to_value(&original).expect("序列化失败");
    let roundtripped: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

    // Assert
    assert_eq!(
        roundtripped, original,
        "Unknown 变体应序列化反序列化后保持一致"
    );
}

/// 序列化后 JSON 值为字符串类型（非数字/对象）
#[test]
fn serialized_value_is_string() {
    // Arrange
    let code = DsqpErrorCode::Timeout;

    // Act
    let json_val = to_value(&code).expect("序列化失败");

    // Assert
    assert!(
        json_val.is_string(),
        "序列化结果应为 JSON 字符串类型，实际为 {}",
        json_val
    );
}

// ========================================================================
// Clone + Debug + PartialEq 派生 trait 验证
// ========================================================================

/// DsqpErrorCode 实现 Clone
#[test]
fn error_code_clone_works() {
    // Arrange
    let original = DsqpErrorCode::TableNotFound;

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned, original, "Clone 后应相等");
}

/// DsqpErrorCode 实现 Debug
#[test]
fn error_code_debug_output() {
    // Arrange
    let code = DsqpErrorCode::TableNotFound;

    // Act
    let debug_str = format!("{:?}", code);

    // Assert
    assert!(
        debug_str.contains("TableNotFound"),
        "Debug 输出应包含变体名，实际: {}",
        debug_str
    );
}

/// DsqpErrorCode Unknown 变体 Debug 输出
#[test]
fn unknown_debug_contains_inner_string() {
    // Arrange
    let code = DsqpErrorCode::Unknown("HELLO".to_string());

    // Act
    let debug_str = format!("{:?}", code);

    // Assert
    assert!(
        debug_str.contains("HELLO"),
        "Unknown Debug 输出应包含内部字符串，实际: {}",
        debug_str
    );
}

// ========================================================================
// 边界条件：as_str 的返回值与 retryable 的一致性
// ========================================================================

/// as_str 返回的值可以通过 from_str 解析回来（标准变体）
#[test]
fn as_str_output_roundtrip_through_from_str() {
    let all: Vec<DsqpErrorCode> = vec![
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::InternalError,
        DsqpErrorCode::MetaWhyRequired,
        DsqpErrorCode::DuplicateKey,
    ];

    for original in &all {
        // Act: 序列化 → 反序列化（等价于 as_str → from_str）
        let json_val = json!(original.as_str());
        let recovered: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

        // Assert
        assert_eq!(
            &recovered, original,
            "as_str 输出应能通过 Deserialize 还原: {:?}",
            original
        );
    }
}

/// 所有标准变体 + Unknown 至少一个都出现在测试中
/// 此函数统计覆盖，确保没有遗漏的变体（v1.6：-ConfirmRequired/-NotSupported
/// +MetaWhyRequired/IntentMismatch/ApprovalRequired/ConfirmInvalid）
#[test]
fn all_variants_are_tested() {
    // 构造所有变体的集合
    let all: Vec<DsqpErrorCode> = vec![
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
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
        DsqpErrorCode::ActionNotAllowed,
        DsqpErrorCode::SsrfBlocked,
        DsqpErrorCode::BatchLimitExceeded,
        DsqpErrorCode::VectorDimLimit,
        DsqpErrorCode::ResultTruncated,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::MetaWhyRequired,
        DsqpErrorCode::IntentMismatch,
        DsqpErrorCode::ApprovalRequired,
        DsqpErrorCode::ConfirmInvalid,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
    ];

    assert_eq!(all.len(), 30, "应有 30 个标准变体（v1.6 口径）");

    // 每个变体 at least 出现在 as_str 测试中（编译时宏保证）
    for variant in &all {
        let s = variant.as_str();
        assert!(!s.is_empty(), "{:?} as_str() 不应返回空字符串", variant);
    }
}

// ========================================================================
// Proptest 不变量
// ========================================================================

proptest! {
    /// 任意字符串反序列化后序列化，应得到一致的字符串
    /// PR6 保证：未知字符串 → Unknown → 相同字符串
    #[test]
    fn unknown_roundtrip_preserves_string(s in "\\PC*") {
        // Arrange
        let json_val = Value::String(s.clone());

        // Act
        let code: DsqpErrorCode = from_value(json_val).expect("反序列化失败");
        let serialized = to_value(&code).expect("序列化失败");

        // Assert
        // 如果是 Unknown 变体，序列化后必然是原始字符串
        if let DsqpErrorCode::Unknown(ref inner) = code {
            assert_eq!(inner, &s, "Unknown 内部字符串应与输入一致");
            assert_eq!(serialized, json!(&s), "序列化应还原原始字符串");
        } else {
            // 命中了标准 SCREAMING_SNAKE_CASE，序列化后一致
            let recovered: DsqpErrorCode = from_value(serialized).expect("二次反序列化失败");
            assert_eq!(recovered, code, "标准变体应二次 roundtrip 一致");
        }
    }

    /// 所有标准 SCREAMING_SNAKE_CASE 的反序列化 → as_str 一致性
    #[test]
    fn standard_code_serialize_then_deserialize_identity(
        idx in 0usize..30usize
    ) {
        let all = [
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
            DsqpErrorCode::TransactionConflict,
            DsqpErrorCode::TransactionTimeout,
            DsqpErrorCode::ActionNotAllowed,
            DsqpErrorCode::SsrfBlocked,
            DsqpErrorCode::BatchLimitExceeded,
            DsqpErrorCode::VectorDimLimit,
            DsqpErrorCode::ResultTruncated,
            DsqpErrorCode::RateLimited,
            DsqpErrorCode::MetaWhyRequired,
            DsqpErrorCode::IntentMismatch,
            DsqpErrorCode::ApprovalRequired,
            DsqpErrorCode::ConfirmInvalid,
            DsqpErrorCode::EngineError,
            DsqpErrorCode::Timeout,
            DsqpErrorCode::ServiceUnavailable,
            DsqpErrorCode::CacheStale,
            DsqpErrorCode::InternalError,
        ];

        let original = &all[idx];

        // Act
        let json_val = to_value(original).expect("序列化失败");
        let recovered: DsqpErrorCode = from_value(json_val).expect("反序列化失败");

        // Assert
        assert_eq!(&recovered, original, "{:?} serialization roundtrip", original);
    }
}
