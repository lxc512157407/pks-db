/// DSQP v1.5 response, error types, warnings, and batch transaction structures
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use super::operation::DsqpOperation;
use super::request::DsqpRequest;

// ========================================================================
// Batch Transactions
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpBatchTransaction {
    #[serde(rename = "transaction")]
    pub operations: Vec<DsqpRequest>,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpInteractiveTransaction {
    pub transaction_id: String,
    pub operation: DsqpOperation,
    #[serde(default)]
    pub isolation_level: Option<String>,
    #[serde(default)]
    pub batch: Vec<DsqpRequest>,
}

// ========================================================================
// Warning (非阻塞警告)
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpWarning {
    /// 警告码: AMBIGUOUS_FIELD / RESULT_TRUNCATED / TYPE_APPROXIMATE / PERFORMANCE_HINT
    pub code: String,
    /// 人类可读的警告描述
    pub message: String,
    /// 涉及的字段列表（如歧义字段名）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

impl DsqpWarning {
    pub fn ambiguous_field(field: &str, tables: &[&str]) -> Self {
        let fields: Vec<String> = tables.iter().map(|t| format!("{}.{}", t, field)).collect();
        Self {
            code: "AMBIGUOUS_FIELD".into(),
            message: format!(
                "字段 '{}' 在多个表中存在，已全部返回",
                field
            ),
            fields: Some(fields),
        }
    }

    pub fn result_truncated(limit: usize) -> Self {
        Self {
            code: "RESULT_TRUNCATED".into(),
            message: format!("结果超过上限被截断，仅返回 {} 条", limit),
            fields: None,
        }
    }
}

// ========================================================================
// Suggestion (智能修正建议)
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpSuggestion {
    /// 修正建议文本
    pub message: String,
    /// 修正后的完整请求（AI 可直接重发）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrected_query: Option<Value>,
}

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
        match s.as_str() {
            "TABLE_NOT_FOUND" => Ok(Self::TableNotFound),
            "FIELD_NOT_FOUND" => Ok(Self::FieldNotFound),
            "OPERATION_NOT_SUPPORTED" => Ok(Self::OperationNotSupported),
            "INVALID_FILTER" => Ok(Self::InvalidFilter),
            "INVALID_TYPE" => Ok(Self::InvalidType),
            "MISSING_REQUIRED" => Ok(Self::MissingRequired),
            "DUPLICATE_KEY" => Ok(Self::DuplicateKey),
            "NOT_FOUND" => Ok(Self::NotFound),
            "INVALID_REQUEST" => Ok(Self::InvalidRequest),
            "CAPACITY_EXCEEDED" => Ok(Self::CapacityExceeded),
            "FOREIGN_KEY_VIOLATION" => Ok(Self::ForeignKeyViolation),
            "NOT_NULL_VIOLATION" => Ok(Self::NotNullViolation),
            "TRANSACTION_NOT_FOUND" => Ok(Self::TransactionNotFound),
            "TRANSACTION_CONFLICT" => Ok(Self::TransactionConflict),
            "TRANSACTION_TIMEOUT" => Ok(Self::TransactionTimeout),
            "ACTION_NOT_ALLOWED" => Ok(Self::ActionNotAllowed),
            "SSRF_BLOCKED" => Ok(Self::SsrfBlocked),
            "CONFIRM_REQUIRED" => Ok(Self::ConfirmRequired),
            "BATCH_LIMIT_EXCEEDED" => Ok(Self::BatchLimitExceeded),
            "VECTOR_DIM_LIMIT" => Ok(Self::VectorDimLimit),
            "RESULT_TRUNCATED" => Ok(Self::ResultTruncated),
            "RATE_LIMITED" => Ok(Self::RateLimited),
            "NOT_SUPPORTED" => Ok(Self::NotSupported),
            "ENGINE_ERROR" => Ok(Self::EngineError),
            "TIMEOUT" => Ok(Self::Timeout),
            "SERVICE_UNAVAILABLE" => Ok(Self::ServiceUnavailable),
            "CACHE_STALE" => Ok(Self::CacheStale),
            "INTERNAL_ERROR" => Ok(Self::InternalError),
            // 向后兼容：旧的 snake_case/PascalCase 命名
            "table_not_found" | "TableNotFound" => Ok(Self::TableNotFound),
            "field_not_found" | "FieldNotFound" => Ok(Self::FieldNotFound),
            "invalid_filter" | "InvalidFilter" => Ok(Self::InvalidFilter),
            "type_mismatch" | "TypeMismatch" => Ok(Self::InvalidType),
            "validation_failed" | "ValidationFailed" => Ok(Self::MissingRequired),
            "unique_violation" | "UniqueViolation" => Ok(Self::DuplicateKey),
            "not_null_violation" | "NotNullViolation" => Ok(Self::NotNullViolation),
            "foreign_key_violation" | "ForeignKeyViolation" => Ok(Self::ForeignKeyViolation),
            "transaction_not_found" | "TransactionNotFound" => Ok(Self::TransactionNotFound),
            "transaction_conflict" | "TransactionConflict" => Ok(Self::TransactionConflict),
            "transaction_timeout" | "TransactionTimeout" => Ok(Self::TransactionTimeout),
            "storage_error" | "StorageError" => Ok(Self::EngineError),
            "permission_denied" | "PermissionDenied" => Ok(Self::ActionNotAllowed),
            "invalid_operation" | "InvalidOperation" => Ok(Self::OperationNotSupported),
            "invalid_request" | "InvalidRequest" => Ok(Self::InvalidRequest),
            "capacity_exceeded" | "CapacityExceeded" => Ok(Self::CapacityExceeded),
            "internal_error" | "InternalError" => Ok(Self::InternalError),
            _ => Ok(Self::InternalError),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpError {
    pub code: DsqpErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    /// 修正建议（可选）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<DsqpSuggestion>,
}

impl DsqpError {
    pub fn new(code: DsqpErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            suggestion: None,
        }
    }
    pub fn with_detail(
        code: DsqpErrorCode,
        message: impl Into<String>,
        detail: Value,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            detail: Some(detail),
            suggestion: None,
        }
    }
    pub fn with_suggestion(
        code: DsqpErrorCode,
        message: impl Into<String>,
        suggestion: DsqpSuggestion,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            suggestion: Some(suggestion),
        }
    }
    /// 是否可重试
    pub fn retryable(&self) -> bool {
        self.code.retryable()
    }
}

impl std::fmt::Display for DsqpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

// ========================================================================
// DSQP v1.5 Response
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpResponse {
    /// 响应状态: "success" | "error"
    pub status: String,
    pub data: Vec<HashMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub operation: String,
    pub table: String,
    // ── 分页 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u64>,
    // ── 错误 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<DsqpErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<DsqpSuggestion>,
    // ── 警告 ──
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<DsqpWarning>,
    // ── explain / dry_run ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    // ── 追踪 (§10.3.11) ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    // ── 分页更多标记 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
}

impl Default for DsqpResponse {
    fn default() -> Self {
        Self {
            status: "success".into(),
            data: vec![],
            total: None,
            operation: String::new(),
            table: String::new(),
            page: None,
            page_size: None,
            error: None,
            error_code: None,
            retryable: None,
            suggestion: None,
            warnings: Vec::new(),
            explain: None,
            valid: None,
            trace_id: None,
            has_more: None,
        }
    }
}

impl DsqpResponse {
    pub fn ok(
        operation: &str,
        table: &str,
        data: Vec<HashMap<String, Value>>,
        total: Option<u64>,
    ) -> Self {
        Self {
            status: "success".into(),
            data,
            total,
            operation: operation.into(),
            table: table.into(),
            page: None,
            page_size: None,
            error: None,
            error_code: None,
            retryable: None,
            suggestion: None,
            warnings: Vec::new(),
            explain: None,
            valid: None,
            trace_id: None,
            has_more: None,
        }
    }

    pub fn ok_with_pagination(
        operation: &str,
        table: &str,
        data: Vec<HashMap<String, Value>>,
        total: Option<u64>,
        page: u64,
        page_size: u64,
    ) -> Self {
        let mut resp = Self::ok(operation, table, data, total);
        resp.page = Some(page);
        resp.page_size = Some(page_size);
        resp
    }

    pub fn ok_with_warnings(
        operation: &str,
        table: &str,
        data: Vec<HashMap<String, Value>>,
        total: Option<u64>,
        warnings: Vec<DsqpWarning>,
    ) -> Self {
        let mut resp = Self::ok(operation, table, data, total);
        resp.warnings = warnings;
        resp
    }

    pub fn err(operation: &str, table: &str, err: DsqpError) -> Self {
        let retryable = err.retryable();
        Self {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            page: None,
            page_size: None,
            error: Some(err.message),
            error_code: Some(err.code),
            retryable: Some(retryable),
            suggestion: err.suggestion,
            warnings: Vec::new(),
            explain: None,
            valid: None,
            trace_id: None,
            has_more: None,
        }
    }

    /// dry_run 校验结果
    pub fn dry_run_result(valid: bool, errors: Vec<Value>, warnings: Vec<DsqpWarning>) -> Self {
        Self {
            status: if valid { "success" } else { "error" }.into(),
            data: vec![],
            total: None,
            operation: "dry_run".into(),
            table: String::new(),
            page: None,
            page_size: None,
            error: if valid {
                None
            } else {
                Some("Validation failed".into())
            },
            error_code: if valid {
                None
            } else {
                Some(DsqpErrorCode::InvalidRequest)
            },
            retryable: Some(false),
            suggestion: None,
            warnings,
            explain: None,
            valid: Some(valid),
            trace_id: None,
            has_more: None,
        }
    }

    /// explain 执行计划结果
    pub fn explain_result(operation: &str, table: &str, plan: Value) -> Self {
        Self {
            status: "success".into(),
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            page: None,
            page_size: None,
            error: None,
            error_code: None,
            retryable: None,
            suggestion: None,
            warnings: Vec::new(),
            explain: Some(plan),
            valid: None,
            trace_id: None,
            has_more: None,
        }
    }
}
