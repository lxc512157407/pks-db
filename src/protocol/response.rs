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
    // ── JOIN/结果集截断标记 ──
    // BATCH10-🟡-1: 当结果集因上限被截断时（如 JOIN 笛卡尔积保护），设为 true。
    // 客户端据此判断是否需要翻页或追加查询，避免误判"结果为空"。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    // ── 搜索模式（AI 原生智能降级）──
    // "hybrid" | "hybrid_auto_embed" | "text_only_fallback"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_mode: Option<String>,
    // ── 审计 Old/New Value（P0-2 等保审计）──
    // old_values: 变更前行数据（UPDATE/DELETE 有值，INSERT 为 None）
    // new_values: 变更后行数据（INSERT/UPDATE 有值，DELETE 为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_values: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_values: Option<Value>,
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
            truncated: None,
            search_mode: None,
            old_values: None,
            new_values: None,
        }
    }
}

impl DsqpResponse {
    /// 构造基础成功响应
    ///
    /// BATCH10-🟡-1: `truncated` 固定为 `None`，普通 SELECT/非 JOIN 场景不截断。
    /// JOIN 超限场景由 `build_join_response` 单独设置 `truncated: Some(true)`。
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
            truncated: None,
            search_mode: None,
            old_values: None,
            new_values: None,
        }
    }

    /// 构造错误响应
    ///
    /// BATCH10-🟡-1: 错误响应不携带 `truncated`（语义上错误响应不存在"截断"）。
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
            truncated: None,
            search_mode: None,
            old_values: None,
            new_values: None,
        }
    }

    // B59: 便捷构造器（铁律 22），消除 124 处手写 DsqpResponse 字面量重复

    /// 构造空数据成功响应（无 total）
    pub fn ok_empty(operation: &str, table: &str) -> Self {
        Self::ok(operation, table, vec![], None)
    }

    /// 构造带 operation+table 的简单错误响应（消除 124 处重复的 err 字面量）
    ///
    /// BATCH10-🟡-1: 错误响应不携带 `truncated`，语义上错误响应不存在"截断"。
    pub fn err_simple(operation: &str, table: &str, code: DsqpErrorCode, msg: &str) -> Self {
        Self {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            integrity_hash: None,
            page: None,
            page_size: None,
            error: Some(msg.into()),
            error_code: Some(code),
            retryable: Some(false),
            suggestion: None,
            warnings: Vec::new(),
            explain: None,
            valid: None,
            trace_id: None,
            has_more: None,
            truncated: None,
            search_mode: None,
            old_values: None,
            new_values: None,
        }
    }

    /// 从 PksError 构造错误响应（统一 error_code 映射）
    ///
    /// BATCH10-🟡-1: 委托 `err_simple` 构造，不携带 `truncated`。
    pub fn from_error(operation: &str, table: &str, e: &crate::error::PksError) -> Self {
        use super::response_error_code::DsqpErrorCode;
        let code = match e {
            crate::error::PksError::TableNotFound(_) => DsqpErrorCode::TableNotFound,
            crate::error::PksError::PermissionDenied(_) => DsqpErrorCode::ActionNotAllowed,
            crate::error::PksError::InvalidOperation(_) => DsqpErrorCode::OperationNotSupported,
            crate::error::PksError::ValidationError(_) => DsqpErrorCode::InvalidRequest,
            _ => DsqpErrorCode::EngineError,
        };
        Self::err_simple(operation, table, code, &e.to_string())
    }
}
