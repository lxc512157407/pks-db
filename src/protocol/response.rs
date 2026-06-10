/// DSQP response, error types, and batch transaction structures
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
// Structured Error
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DsqpErrorCode {
    InvalidRequest,
    InvalidFilter,
    InvalidOperation,
    ValidationFailed,
    CapacityExceeded,
    TableNotFound,
    FieldNotFound,
    TypeMismatch,
    UniqueViolation,
    NotNullViolation,
    ForeignKeyViolation,
    TransactionNotFound,
    TransactionConflict,
    TransactionTimeout,
    StorageError,
    PermissionDenied,
    InternalError,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpError {
    pub code: DsqpErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl DsqpError {
    pub fn new(code: DsqpErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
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
        }
    }
}

impl std::fmt::Display for DsqpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

// ========================================================================
// DSQP Response
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpResponse {
    pub data: Vec<HashMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub operation: String,
    pub table: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<DsqpErrorCode>,
}

impl DsqpResponse {
    pub fn ok(
        operation: &str,
        table: &str,
        data: Vec<HashMap<String, Value>>,
        total: Option<u64>,
    ) -> Self {
        Self {
            data,
            total,
            operation: operation.into(),
            table: table.into(),
            error: None,
            error_code: None,
        }
    }
    pub fn err(operation: &str, table: &str, err: DsqpError) -> Self {
        Self {
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            error: Some(err.message),
            error_code: Some(err.code),
        }
    }
}
