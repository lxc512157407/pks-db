/// 覆盖率驱动测试：src/protocol/response_error_code.rs 完整覆盖
///
/// 测试 DsqpErrorCode 的所有变体和功能：
/// - 所有29个错误码的 as_str() 方法
/// - retryable() 方法覆盖所有可重试和不可重试情况
/// - 序列化/反序列化包含向后兼容的别名映射
/// - Unknown 变体处理
use pks_db::protocol::DsqpErrorCode;

// =========================================================================
// as_str() 方法完整覆盖测试
// =========================================================================

#[test]
fn as_str_all_client_error_codes() {
    // 测试所有4xx客户端错误码
    let client_errors = vec![
        (DsqpErrorCode::TableNotFound, "TABLE_NOT_FOUND"),
        (DsqpErrorCode::FieldNotFound, "FIELD_NOT_FOUND"),
        (
            DsqpErrorCode::OperationNotSupported,
            "OPERATION_NOT_SUPPORTED",
        ),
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
    ];

    for (code, expected_str) in client_errors {
        assert_eq!(
            code.as_str(),
            expected_str,
            "as_str() failed for {:?}",
            code
        );
    }
}

#[test]
fn as_str_all_server_error_codes() {
    // 测试所有5xx服务端错误码
    let server_errors = vec![
        (DsqpErrorCode::EngineError, "ENGINE_ERROR"),
        (DsqpErrorCode::Timeout, "TIMEOUT"),
        (DsqpErrorCode::ServiceUnavailable, "SERVICE_UNAVAILABLE"),
        (DsqpErrorCode::CacheStale, "CACHE_STALE"),
        (DsqpErrorCode::InternalError, "INTERNAL_ERROR"),
    ];

    for (code, expected_str) in server_errors {
        assert_eq!(
            code.as_str(),
            expected_str,
            "as_str() failed for {:?}",
            code
        );
    }
}

#[test]
fn as_str_unknown_error_code() {
    // 测试 Unknown 变体返回原始字符串
    let custom_error = DsqpErrorCode::Unknown("CUSTOM_ERROR_CODE".to_string());
    assert_eq!(custom_error.as_str(), "CUSTOM_ERROR_CODE");

    let another_custom = DsqpErrorCode::Unknown("RATE_LIMIT_EXCEEDED".to_string());
    assert_eq!(another_custom.as_str(), "RATE_LIMIT_EXCEEDED");
}

// =========================================================================
// retryable() 方法完整覆盖测试
// =========================================================================

#[test]
fn retryable_true_for_retryable_errors() {
    // 测试所有可重试的错误码
    let retryable_errors = vec![
        DsqpErrorCode::ConfirmRequired,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
    ];

    for error in retryable_errors {
        assert!(error.retryable(), "{:?} should be retryable", error);
    }
}

#[test]
fn retryable_false_for_non_retryable_errors() {
    // 测试所有不可重试的错误码
    let non_retryable_errors = vec![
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

    for error in non_retryable_errors {
        assert!(!error.retryable(), "{:?} should not be retryable", error);
    }
}

#[test]
fn retryable_unknown_error() {
    // 测试 Unknown 变体默认不可重试
    let unknown_error = DsqpErrorCode::Unknown("UNKNOWN_ERROR".to_string());
    assert!(
        !unknown_error.retryable(),
        "Unknown errors should not be retryable"
    );
}

// =========================================================================
// 序列化/反序列化测试
// =========================================================================

#[test]
fn serialize_all_error_codes() {
    // 测试所有错误码的序列化
    let all_codes = vec![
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
        DsqpErrorCode::ConfirmRequired,
        DsqpErrorCode::BatchLimitExceeded,
        DsqpErrorCode::VectorDimLimit,
        DsqpErrorCode::ResultTruncated,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::NotSupported,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
    ];

    for code in all_codes {
        let serialized = serde_json::to_string(&code).unwrap();
        assert!(
            serialized.starts_with("\""),
            "Serialized value should be a string"
        );
        assert!(
            serialized.ends_with("\""),
            "Serialized value should be a string"
        );
    }
}

#[test]
fn deserialize_canonical_error_codes() {
    // 测试标准格式的反序列化
    let canonical_codes = vec![
        ("TABLE_NOT_FOUND", DsqpErrorCode::TableNotFound),
        ("FIELD_NOT_FOUND", DsqpErrorCode::FieldNotFound),
        (
            "OPERATION_NOT_SUPPORTED",
            DsqpErrorCode::OperationNotSupported,
        ),
        ("INVALID_FILTER", DsqpErrorCode::InvalidFilter),
        ("INVALID_TYPE", DsqpErrorCode::InvalidType),
        ("MISSING_REQUIRED", DsqpErrorCode::MissingRequired),
        ("DUPLICATE_KEY", DsqpErrorCode::DuplicateKey),
        ("NOT_FOUND", DsqpErrorCode::NotFound),
        ("INVALID_REQUEST", DsqpErrorCode::InvalidRequest),
        ("CAPACITY_EXCEEDED", DsqpErrorCode::CapacityExceeded),
        ("FOREIGN_KEY_VIOLATION", DsqpErrorCode::ForeignKeyViolation),
        ("NOT_NULL_VIOLATION", DsqpErrorCode::NotNullViolation),
        ("TRANSACTION_NOT_FOUND", DsqpErrorCode::TransactionNotFound),
        ("TRANSACTION_CONFLICT", DsqpErrorCode::TransactionConflict),
        ("TRANSACTION_TIMEOUT", DsqpErrorCode::TransactionTimeout),
        ("ACTION_NOT_ALLOWED", DsqpErrorCode::ActionNotAllowed),
        ("SSRF_BLOCKED", DsqpErrorCode::SsrfBlocked),
        ("CONFIRM_REQUIRED", DsqpErrorCode::ConfirmRequired),
        ("BATCH_LIMIT_EXCEEDED", DsqpErrorCode::BatchLimitExceeded),
        ("VECTOR_DIM_LIMIT", DsqpErrorCode::VectorDimLimit),
        ("RESULT_TRUNCATED", DsqpErrorCode::ResultTruncated),
        ("RATE_LIMITED", DsqpErrorCode::RateLimited),
        ("NOT_SUPPORTED", DsqpErrorCode::NotSupported),
        ("ENGINE_ERROR", DsqpErrorCode::EngineError),
        ("TIMEOUT", DsqpErrorCode::Timeout),
        ("SERVICE_UNAVAILABLE", DsqpErrorCode::ServiceUnavailable),
        ("CACHE_STALE", DsqpErrorCode::CacheStale),
        ("INTERNAL_ERROR", DsqpErrorCode::InternalError),
    ];

    for (str_code, expected) in canonical_codes {
        let deserialized: DsqpErrorCode =
            serde_json::from_str(&format!("\"{}\"", str_code)).unwrap();
        assert_eq!(deserialized, expected, "Failed to deserialize {}", str_code);
    }
}

#[test]
fn deserialize_backward_compatible_aliases() {
    // 测试向后兼容的别名映射
    let alias_mappings = vec![
        // snake_case 别名
        ("table_not_found", DsqpErrorCode::TableNotFound),
        ("field_not_found", DsqpErrorCode::FieldNotFound),
        ("invalid_filter", DsqpErrorCode::InvalidFilter),
        ("type_mismatch", DsqpErrorCode::InvalidType),
        ("validation_failed", DsqpErrorCode::MissingRequired),
        ("unique_violation", DsqpErrorCode::DuplicateKey),
        ("not_null_violation", DsqpErrorCode::NotNullViolation),
        ("foreign_key_violation", DsqpErrorCode::ForeignKeyViolation),
        ("transaction_not_found", DsqpErrorCode::TransactionNotFound),
        ("transaction_conflict", DsqpErrorCode::TransactionConflict),
        ("transaction_timeout", DsqpErrorCode::TransactionTimeout),
        ("storage_error", DsqpErrorCode::EngineError),
        ("permission_denied", DsqpErrorCode::ActionNotAllowed),
        ("invalid_operation", DsqpErrorCode::OperationNotSupported),
        ("invalid_request", DsqpErrorCode::InvalidRequest),
        ("capacity_exceeded", DsqpErrorCode::CapacityExceeded),
        ("internal_error", DsqpErrorCode::InternalError),
        // PascalCase 别名
        ("TableNotFound", DsqpErrorCode::TableNotFound),
        ("FieldNotFound", DsqpErrorCode::FieldNotFound),
        ("InvalidFilter", DsqpErrorCode::InvalidFilter),
        ("TypeMismatch", DsqpErrorCode::InvalidType),
        ("ValidationFailed", DsqpErrorCode::MissingRequired),
        ("UniqueViolation", DsqpErrorCode::DuplicateKey),
        ("NotNullViolation", DsqpErrorCode::NotNullViolation),
        ("ForeignKeyViolation", DsqpErrorCode::ForeignKeyViolation),
        ("TransactionNotFound", DsqpErrorCode::TransactionNotFound),
        ("TransactionConflict", DsqpErrorCode::TransactionConflict),
        ("TransactionTimeout", DsqpErrorCode::TransactionTimeout),
        ("StorageError", DsqpErrorCode::EngineError),
        ("PermissionDenied", DsqpErrorCode::ActionNotAllowed),
        ("InvalidOperation", DsqpErrorCode::OperationNotSupported),
        ("InvalidRequest", DsqpErrorCode::InvalidRequest),
        ("CapacityExceeded", DsqpErrorCode::CapacityExceeded),
        ("InternalError", DsqpErrorCode::InternalError),
    ];

    for (alias_str, expected) in alias_mappings {
        let deserialized: DsqpErrorCode =
            serde_json::from_str(&format!("\"{}\"", alias_str)).unwrap();
        assert_eq!(
            deserialized, expected,
            "Failed to deserialize alias {}",
            alias_str
        );
    }
}

#[test]
fn deserialize_unknown_error_codes() {
    // 测试未知错误码保留为 Unknown 变体
    let unknown_codes = vec![
        "RATE_LIMIT_EXCEEDED",
        "DATABASE_LOCKED",
        "QUOTA_EXCEEDED",
        "NETWORK_UNREACHABLE",
    ];

    for unknown_str in unknown_codes {
        let deserialized: DsqpErrorCode =
            serde_json::from_str(&format!("\"{}\"", unknown_str)).unwrap();
        match deserialized {
            DsqpErrorCode::Unknown(s) => {
                assert_eq!(
                    s, unknown_str,
                    "Unknown error should preserve original string"
                );
            }
            _ => panic!("Expected Unknown variant for {}", unknown_str),
        }
    }
}

#[test]
fn serialize_unknown_error_codes() {
    // 测试 Unknown 变体的序列化保留原始值
    let unknown_error = DsqpErrorCode::Unknown("RATE_LIMIT_EXCEEDED".to_string());
    let serialized = serde_json::to_string(&unknown_error).unwrap();

    assert_eq!(serialized, "\"RATE_LIMIT_EXCEEDED\"");
}

#[test]
fn roundtrip_all_error_codes() {
    // 测试所有错误码的序列化/反序列化往返
    let all_codes = vec![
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
        DsqpErrorCode::ConfirmRequired,
        DsqpErrorCode::BatchLimitExceeded,
        DsqpErrorCode::VectorDimLimit,
        DsqpErrorCode::ResultTruncated,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::NotSupported,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
    ];

    for original_code in all_codes {
        let serialized = serde_json::to_string(&original_code).unwrap();
        let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).unwrap();
        assert_eq!(
            deserialized, original_code,
            "Roundtrip failed for {:?}",
            original_code
        );
    }
}

#[test]
fn roundtrip_unknown_error_codes() {
    // 测试 Unknown 变体的往返保留原始值
    let original_unknown = DsqpErrorCode::Unknown("CUSTOM_ERROR".to_string());
    let serialized = serde_json::to_string(&original_unknown).unwrap();
    let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).unwrap();

    match deserialized {
        DsqpErrorCode::Unknown(s) => {
            assert_eq!(s, "CUSTOM_ERROR", "Unknown value should be preserved");
        }
        _ => panic!("Expected Unknown variant after roundtrip"),
    }
}

#[test]
fn roundtrip_backward_compatible_aliases() {
    // 测试别名映射的往返一致性
    let aliases = vec![
        "table_not_found",
        "TableNotFound",
        "invalid_filter",
        "InvalidFilter",
        "type_mismatch",
        "TypeMismatch",
        "storage_error",
        "StorageError",
    ];

    for alias in aliases {
        let deserialized: DsqpErrorCode = serde_json::from_str(&format!("\"{}\"", alias)).unwrap();
        let serialized = serde_json::to_string(&deserialized).unwrap();

        // 序列化后应该转换为标准格式
        let expected_code = match alias {
            "table_not_found" | "TableNotFound" => "TABLE_NOT_FOUND",
            "invalid_filter" | "InvalidFilter" => "INVALID_FILTER",
            "type_mismatch" | "TypeMismatch" => "INVALID_TYPE",
            "storage_error" | "StorageError" => "ENGINE_ERROR",
            _ => panic!("Unexpected alias: {}", alias),
        };

        assert_eq!(serialized, format!("\"{}\"", expected_code));
    }
}

// =========================================================================
// 边界条件和特殊情况
// =========================================================================

#[test]
fn as_str_empty_unknown() {
    // 测试 Unknown 为空字符串的情况
    let empty_unknown = DsqpErrorCode::Unknown(String::new());
    assert_eq!(empty_unknown.as_str(), "");
}

#[test]
fn serialize_deserialize_empty_unknown() {
    // 测试空 Unknown 的序列化/反序列化
    let empty_unknown = DsqpErrorCode::Unknown(String::new());
    let serialized = serde_json::to_string(&empty_unknown).unwrap();
    assert_eq!(serialized, "\"\"");

    let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).unwrap();
    match deserialized {
        DsqpErrorCode::Unknown(s) => {
            assert!(s.is_empty());
        }
        _ => panic!("Expected Unknown with empty string"),
    }
}

#[test]
fn deserialize_very_long_unknown_error() {
    // 测试很长的未知错误码字符串
    let long_error = "A".repeat(1000);
    let deserialized: DsqpErrorCode = serde_json::from_str(&format!("\"{}\"", long_error)).unwrap();

    match deserialized {
        DsqpErrorCode::Unknown(s) => {
            assert_eq!(s.len(), 1000);
        }
        _ => panic!("Expected Unknown for long error code"),
    }
}

#[test]
fn deserialize_error_with_special_chars() {
    // 测试包含特殊字符的未知错误码
    let special_errors = vec![
        "ERROR-123",
        "ERROR_WITH_UNDERSCORE",
        "ERROR.WITH.DOTS",
        "ERROR:WITH:COLONS",
        "ERROR/WITH/SLASHES",
    ];

    for special_error in special_errors {
        let deserialized: DsqpErrorCode =
            serde_json::from_str(&format!("\"{}\"", special_error)).unwrap();
        match deserialized {
            DsqpErrorCode::Unknown(s) => {
                assert_eq!(s, special_error);
            }
            _ => panic!("Expected Unknown for special error: {}", special_error),
        }
    }
}

#[test]
fn deserialize_lowercase_standard_errors() {
    // 测试小写格式的标准错误码也能正确反序列化
    let lowercase_mappings = vec![
        ("table_not_found", DsqpErrorCode::TableNotFound),
        ("field_not_found", DsqpErrorCode::FieldNotFound),
        ("invalid_filter", DsqpErrorCode::InvalidFilter),
        (
            "operation_not_supported",
            DsqpErrorCode::OperationNotSupported,
        ),
        ("invalid_type", DsqpErrorCode::InvalidType),
        ("missing_required", DsqpErrorCode::MissingRequired),
        ("duplicate_key", DsqpErrorCode::DuplicateKey),
        ("not_found", DsqpErrorCode::NotFound),
        ("invalid_request", DsqpErrorCode::InvalidRequest),
        ("capacity_exceeded", DsqpErrorCode::CapacityExceeded),
        ("foreign_key_violation", DsqpErrorCode::ForeignKeyViolation),
        ("not_null_violation", DsqpErrorCode::NotNullViolation),
        ("transaction_not_found", DsqpErrorCode::TransactionNotFound),
        ("transaction_conflict", DsqpErrorCode::TransactionConflict),
        ("transaction_timeout", DsqpErrorCode::TransactionTimeout),
        ("action_not_allowed", DsqpErrorCode::ActionNotAllowed),
        ("ssrf_blocked", DsqpErrorCode::SsrfBlocked),
        ("confirm_required", DsqpErrorCode::ConfirmRequired),
        ("batch_limit_exceeded", DsqpErrorCode::BatchLimitExceeded),
        ("vector_dim_limit", DsqpErrorCode::VectorDimLimit),
        ("result_truncated", DsqpErrorCode::ResultTruncated),
        ("rate_limited", DsqpErrorCode::RateLimited),
        ("not_supported", DsqpErrorCode::NotSupported),
        ("engine_error", DsqpErrorCode::EngineError),
        ("timeout", DsqpErrorCode::Timeout),
        ("service_unavailable", DsqpErrorCode::ServiceUnavailable),
        ("cache_stale", DsqpErrorCode::CacheStale),
        ("internal_error", DsqpErrorCode::InternalError),
    ];

    for (lowercase_str, expected) in lowercase_mappings {
        let deserialized: DsqpErrorCode =
            serde_json::from_str(&format!("\"{}\"", lowercase_str)).unwrap();
        assert_eq!(
            deserialized, expected,
            "Failed to deserialize lowercase {}",
            lowercase_str
        );
    }
}

// =========================================================================
// proptest 不变量（铁律 29）
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：序列化往返一致性
    #[test]
    fn prop_serialize_roundtrip_consistency(code_index in 0usize..29usize) {
        let all_codes = vec![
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
            DsqpErrorCode::ConfirmRequired,
            DsqpErrorCode::BatchLimitExceeded,
            DsqpErrorCode::VectorDimLimit,
            DsqpErrorCode::ResultTruncated,
            DsqpErrorCode::RateLimited,
            DsqpErrorCode::NotSupported,
            DsqpErrorCode::EngineError,
            DsqpErrorCode::Timeout,
            DsqpErrorCode::ServiceUnavailable,
            DsqpErrorCode::CacheStale,
            DsqpErrorCode::InternalError,
        ];

        prop_assume!(code_index < all_codes.len());
        let original = all_codes[code_index].clone();

        let serialized = serde_json::to_string(&original).unwrap();
        let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).unwrap();

        prop_assert_eq!(deserialized, original);
    }

    /// 不变量：retryable 属性分类正确性
    #[test]
    fn prop_retryable_classification(is_retryable_type in 0usize..2usize) {
        if is_retryable_type == 0 {
            // 可重试类型
            let retryable_codes = vec![
                DsqpErrorCode::ConfirmRequired,
                DsqpErrorCode::EngineError,
                DsqpErrorCode::Timeout,
                DsqpErrorCode::ServiceUnavailable,
                DsqpErrorCode::CacheStale,
                DsqpErrorCode::RateLimited,
                DsqpErrorCode::TransactionConflict,
                DsqpErrorCode::TransactionTimeout,
            ];

            for code in retryable_codes {
                prop_assert!(code.retryable());
            }
        } else {
            // 不可重试类型
            let non_retryable_codes = vec![
                DsqpErrorCode::TableNotFound,
                DsqpErrorCode::InvalidRequest,
                DsqpErrorCode::OperationNotSupported,
            ];

            for code in non_retryable_codes {
                prop_assert!(!code.retryable());
            }
        }
    }

    /// 不变量：Unknown 错误码保留原始值
    #[test]
    fn prop_unknown_preserves_original_value(error_string in "[a-zA-Z0-9_]{1,50}") {
        let original = DsqpErrorCode::Unknown(error_string.clone());
        let serialized = serde_json::to_string(&original).unwrap();
        let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).unwrap();

        match deserialized {
            DsqpErrorCode::Unknown(s) => {
                prop_assert_eq!(s, error_string);
            }
            _ => prop_assert!(false, "Expected Unknown variant"),
        }
    }
}
