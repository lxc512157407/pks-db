/// DSQP v1.5 标准错误码枚举及其序列化/反序列化实现
///
/// 定义了 4xx 客户端错误与 5xx 服务端错误的完整错误码集合，
/// 支持向前/向后兼容的字符串映射，以及可重试性判定。
use serde::{Deserialize, Serialize};

// ========================================================================
// Structured Error — DSQP v1.5 标准错误码
// ========================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum DsqpErrorCode {
    // 4xx 客户端错误
    TableNotFound,
    FieldNotFound,
    OperationNotSupported,
    InvalidFilter,
    InvalidType,
    MissingRequired,
    DuplicateKey,
    NotFound,
    InvalidRequest,
    CapacityExceeded,
    ForeignKeyViolation,
    NotNullViolation,
    TransactionNotFound,
    TransactionConflict,
    TransactionTimeout,
    ActionNotAllowed,
    SsrfBlocked,
    ConfirmRequired,
    BatchLimitExceeded,
    VectorDimLimit,
    ResultTruncated,
    RateLimited,
    // 版本协商不匹配 (§9.5.5)
    NotSupported,
    // 5xx 服务端错误
    EngineError,
    Timeout,
    ServiceUnavailable,
    CacheStale,
    InternalError,
}

impl DsqpErrorCode {
    /// 序列化为 SCREAMING_SNAKE_CASE 字符串
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::TableNotFound => "TABLE_NOT_FOUND",
            Self::FieldNotFound => "FIELD_NOT_FOUND",
            Self::OperationNotSupported => "OPERATION_NOT_SUPPORTED",
            Self::InvalidFilter => "INVALID_FILTER",
            Self::InvalidType => "INVALID_TYPE",
            Self::MissingRequired => "MISSING_REQUIRED",
            Self::DuplicateKey => "DUPLICATE_KEY",
            Self::NotFound => "NOT_FOUND",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::CapacityExceeded => "CAPACITY_EXCEEDED",
            Self::ForeignKeyViolation => "FOREIGN_KEY_VIOLATION",
            Self::NotNullViolation => "NOT_NULL_VIOLATION",
            Self::TransactionNotFound => "TRANSACTION_NOT_FOUND",
            Self::TransactionConflict => "TRANSACTION_CONFLICT",
            Self::TransactionTimeout => "TRANSACTION_TIMEOUT",
            Self::ActionNotAllowed => "ACTION_NOT_ALLOWED",
            Self::SsrfBlocked => "SSRF_BLOCKED",
            Self::ConfirmRequired => "CONFIRM_REQUIRED",
            Self::BatchLimitExceeded => "BATCH_LIMIT_EXCEEDED",
            Self::VectorDimLimit => "VECTOR_DIM_LIMIT",
            Self::ResultTruncated => "RESULT_TRUNCATED",
            Self::RateLimited => "RATE_LIMITED",
            Self::NotSupported => "NOT_SUPPORTED",
            Self::EngineError => "ENGINE_ERROR",
            Self::Timeout => "TIMEOUT",
            Self::ServiceUnavailable => "SERVICE_UNAVAILABLE",
            Self::CacheStale => "CACHE_STALE",
            Self::InternalError => "INTERNAL_ERROR",
        }
    }

    /// 是否可重试（AI 可不修改请求直接重试）
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::ConfirmRequired
                | Self::EngineError
                | Self::Timeout
                | Self::ServiceUnavailable
                | Self::CacheStale
                | Self::RateLimited
                | Self::TransactionConflict
                | Self::TransactionTimeout
        )
    }
}

impl Serialize for DsqpErrorCode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DsqpErrorCode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_str(&s))
    }
}

impl DsqpErrorCode {
    /// 将字符串解析为错误码，兼容旧的 snake_case / PascalCase 命名
    fn from_str(s: &str) -> Self {
        match s {
            "TABLE_NOT_FOUND" => Self::TableNotFound,
            "FIELD_NOT_FOUND" => Self::FieldNotFound,
            "OPERATION_NOT_SUPPORTED" => Self::OperationNotSupported,
            "INVALID_FILTER" => Self::InvalidFilter,
            "INVALID_TYPE" => Self::InvalidType,
            "MISSING_REQUIRED" => Self::MissingRequired,
            "DUPLICATE_KEY" => Self::DuplicateKey,
            "NOT_FOUND" => Self::NotFound,
            "INVALID_REQUEST" => Self::InvalidRequest,
            "CAPACITY_EXCEEDED" => Self::CapacityExceeded,
            "FOREIGN_KEY_VIOLATION" => Self::ForeignKeyViolation,
            "NOT_NULL_VIOLATION" => Self::NotNullViolation,
            "TRANSACTION_NOT_FOUND" => Self::TransactionNotFound,
            "TRANSACTION_CONFLICT" => Self::TransactionConflict,
            "TRANSACTION_TIMEOUT" => Self::TransactionTimeout,
            "ACTION_NOT_ALLOWED" => Self::ActionNotAllowed,
            "SSRF_BLOCKED" => Self::SsrfBlocked,
            "CONFIRM_REQUIRED" => Self::ConfirmRequired,
            "BATCH_LIMIT_EXCEEDED" => Self::BatchLimitExceeded,
            "VECTOR_DIM_LIMIT" => Self::VectorDimLimit,
            "RESULT_TRUNCATED" => Self::ResultTruncated,
            "RATE_LIMITED" => Self::RateLimited,
            "NOT_SUPPORTED" => Self::NotSupported,
            "ENGINE_ERROR" => Self::EngineError,
            "TIMEOUT" => Self::Timeout,
            "SERVICE_UNAVAILABLE" => Self::ServiceUnavailable,
            "CACHE_STALE" => Self::CacheStale,
            "INTERNAL_ERROR" => Self::InternalError,
            // 向后兼容：旧的 snake_case/PascalCase 命名
            "table_not_found" | "TableNotFound" => Self::TableNotFound,
            "field_not_found" | "FieldNotFound" => Self::FieldNotFound,
            "invalid_filter" | "InvalidFilter" => Self::InvalidFilter,
            "type_mismatch" | "TypeMismatch" => Self::InvalidType,
            "validation_failed" | "ValidationFailed" => Self::MissingRequired,
            "unique_violation" | "UniqueViolation" => Self::DuplicateKey,
            "not_null_violation" | "NotNullViolation" => Self::NotNullViolation,
            "foreign_key_violation" | "ForeignKeyViolation" => Self::ForeignKeyViolation,
            "transaction_not_found" | "TransactionNotFound" => Self::TransactionNotFound,
            "transaction_conflict" | "TransactionConflict" => Self::TransactionConflict,
            "transaction_timeout" | "TransactionTimeout" => Self::TransactionTimeout,
            "storage_error" | "StorageError" => Self::EngineError,
            "permission_denied" | "PermissionDenied" => Self::ActionNotAllowed,
            "invalid_operation" | "InvalidOperation" => Self::OperationNotSupported,
            "invalid_request" | "InvalidRequest" => Self::InvalidRequest,
            "capacity_exceeded" | "CapacityExceeded" => Self::CapacityExceeded,
            "internal_error" | "InternalError" => Self::InternalError,
            _ => Self::InternalError,
        }
    }
}
