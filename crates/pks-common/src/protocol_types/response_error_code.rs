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
    BatchLimitExceeded,
    VectorDimLimit,
    ResultTruncated,
    RateLimited,
    // ── DSQP v1.6 意图闸门（§10.3.16，plan37）──
    /// 毁灭性操作缺 `meta.why` 意图声明
    MetaWhyRequired,
    /// `meta.why` 标签与表策略不匹配（enforce 档拦截）
    IntentMismatch,
    /// L3 审批凭据缺失/无效（verify 档）
    ApprovalRequired,
    /// `meta.confirm_token` 不符/过期/已消费/跨主体（ADR-039）
    ConfirmInvalid,
    // 5xx 服务端错误
    EngineError,
    Timeout,
    ServiceUnavailable,
    CacheStale,
    InternalError,
    /// PR6 修复：保留未知的错误码原值，而非静默降级为 InternalError。
    /// 未来新增的错误码在旧版本中不再丢失信息，调用方可据原始字符串做分支处理。
    Unknown(String),
}

impl DsqpErrorCode {
    /// 序列化为 SCREAMING_SNAKE_CASE 字符串
    ///
    /// PR6: 对于 Unknown 变体，返回原始码值字符串（非 'static）。
    /// 返回类型从 &'static str 改为 &str 以支持 Unknown(String)。
    pub fn as_str(&self) -> &str {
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
            Self::BatchLimitExceeded => "BATCH_LIMIT_EXCEEDED",
            Self::VectorDimLimit => "VECTOR_DIM_LIMIT",
            Self::ResultTruncated => "RESULT_TRUNCATED",
            Self::RateLimited => "RATE_LIMITED",
            Self::MetaWhyRequired => "META_WHY_REQUIRED",
            Self::IntentMismatch => "INTENT_MISMATCH",
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::ConfirmInvalid => "CONFIRM_INVALID",
            Self::EngineError => "ENGINE_ERROR",
            Self::Timeout => "TIMEOUT",
            Self::ServiceUnavailable => "SERVICE_UNAVAILABLE",
            Self::CacheStale => "CACHE_STALE",
            Self::InternalError => "INTERNAL_ERROR",
            // PR6: 原样返回未知错误码字符串
            Self::Unknown(s) => s.as_str(),
        }
    }

    /// 是否可重试（AI 可不修改请求直接重试）
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::EngineError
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
            "BATCH_LIMIT_EXCEEDED" => Self::BatchLimitExceeded,
            "VECTOR_DIM_LIMIT" => Self::VectorDimLimit,
            "RESULT_TRUNCATED" => Self::ResultTruncated,
            "RATE_LIMITED" => Self::RateLimited,
            "META_WHY_REQUIRED" => Self::MetaWhyRequired,
            "INTENT_MISMATCH" => Self::IntentMismatch,
            "APPROVAL_REQUIRED" => Self::ApprovalRequired,
            "CONFIRM_INVALID" => Self::ConfirmInvalid,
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
            // PR6: 未知错误码保留原值，而非静默降级为 InternalError
            other => Self::Unknown(other.to_string()),
        }
    }
}

#[cfg(test)]
mod error_code_tests {
    use super::*;

    #[test]
    fn as_str_stable_names() {
        // wire 稳定名抽查（客户端分支依据，不得漂移）
        assert_eq!(DsqpErrorCode::TableNotFound.as_str(), "TABLE_NOT_FOUND");
        assert_eq!(DsqpErrorCode::DuplicateKey.as_str(), "DUPLICATE_KEY");
        assert_eq!(DsqpErrorCode::RateLimited.as_str(), "RATE_LIMITED");
        assert_eq!(DsqpErrorCode::MetaWhyRequired.as_str(), "META_WHY_REQUIRED");
        assert_eq!(DsqpErrorCode::ApprovalRequired.as_str(), "APPROVAL_REQUIRED");
    }

    #[test]
    fn retryable_classification() {
        for c in [
            DsqpErrorCode::EngineError,
            DsqpErrorCode::Timeout,
            DsqpErrorCode::ServiceUnavailable,
            DsqpErrorCode::CacheStale,
            DsqpErrorCode::RateLimited,
            DsqpErrorCode::TransactionConflict,
            DsqpErrorCode::TransactionTimeout,
        ] {
            assert!(c.retryable(), "{:?} 应可重试", c);
        }
        // 4xx 不可重试
        for c in [
            DsqpErrorCode::TableNotFound,
            DsqpErrorCode::DuplicateKey,
            DsqpErrorCode::InvalidRequest,
            DsqpErrorCode::MetaWhyRequired,
        ] {
            assert!(!c.retryable(), "{:?} 不应重试", c);
        }
    }

    #[test]
    fn serde_roundtrip_named() {
        let c = DsqpErrorCode::RateLimited;
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("RATE_LIMITED"), "{s}");
        let back: DsqpErrorCode = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, DsqpErrorCode::RateLimited));
    }

    #[test]
    fn unknown_preserves_original() {
        // PR6：未知码原值保留（不降级 InternalError）
        let s = "\"FUTURE_CODE_V99\"";
        let c: DsqpErrorCode = serde_json::from_str(s).unwrap();
        match c {
            DsqpErrorCode::Unknown(orig) => assert_eq!(orig, "FUTURE_CODE_V99"),
            other => panic!("应 Unknown: {other:?}"),
        }
        // Unknown 序列化回原字符串
        let out = serde_json::to_string(&DsqpErrorCode::Unknown("FUTURE_CODE_V99".into())).unwrap();
        assert!(out.contains("FUTURE_CODE_V99"), "{out}");
    }
}
