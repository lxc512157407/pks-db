/// DSQP v1.5 响应核心定义
///
/// 本文件仅保留 DsqpResponse 结构体定义、Default 实现以及
/// 最常用的 ok / err 构造方法。其余类型已按职责拆分到同目录下的
/// 兄弟模块中（response_error_code / response_error /
/// response_warning / response_batch / response_builders）。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use super::response_error::{DsqpError, DsqpSuggestion};
use super::response_error_code::DsqpErrorCode;
use super::response_warning::DsqpWarning;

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
    // A58: 最新数据完整性哈希（国密 SM3）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity_hash: Option<String>,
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
            integrity_hash: None,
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
    /// 构造基础成功响应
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
            integrity_hash: None,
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

    /// 构造错误响应
    pub fn err(operation: &str, table: &str, err: DsqpError) -> Self {
        let retryable = err.retryable();
        Self {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            integrity_hash: None,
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
}
