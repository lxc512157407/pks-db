/// DsqpResponse 扩展构造方法
///
/// 提供分页、警告、dry_run 校验、explain 执行计划等
/// 特定场景的响应构造器，核心 ok/err 方法保留在 response.rs 中。
use serde_json::Value;
use std::collections::HashMap;

use super::response::DsqpResponse;
use super::response_error_code::DsqpErrorCode;
use super::response_warning::DsqpWarning;

impl DsqpResponse {
    /// 构造带分页信息的成功响应
    ///
    /// BATCH10-🟡-1: 委托 `ok()` 构造，`truncated` 为 `None`。
    /// 分页场景由 `has_more` 标记是否还有下一页。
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

    /// 构造携带非阻塞警告的成功响应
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

    /// dry_run 校验结果
    ///
    /// A-83-3 修复：`errors` 不再被吞掉；
    /// 校验失败时在 `error` 字段中暴露错误数量与详情。
    /// BATCH10-🟡-1: `truncated` 固定为 `None`（dry_run 不返回结果集，不存在截断）。
    pub fn dry_run_result(
        valid: bool,
        errors: Vec<Value>,
        warnings: Vec<DsqpWarning>,
        table: &str,
    ) -> Self {
        let error_msg = if valid {
            None
        } else if errors.is_empty() {
            Some("Validation failed".into())
        } else {
            let count = errors.len();
            // 最多展示前 5 条错误详情，避免响应体膨胀
            let max_detail = 5usize.min(count);
            let details: Vec<String> = errors[..max_detail]
                .iter()
                .map(|e| {
                    e.get("issue")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?")
                        .to_string()
                })
                .collect();
            let suffix = if count > max_detail {
                format!(" (…+{} more)", count - max_detail)
            } else {
                String::new()
            };
            Some(format!(
                "Validation failed ({} error{}): [{}]{}",
                count,
                if count == 1 { "" } else { "s" },
                details.join("; "),
                suffix
            ))
        };
        Self {
            status: if valid { "success" } else { "error" }.into(),
            data: vec![],
            total: None,
            operation: "dry_run".into(),
            table: table.into(),
            integrity_hash: None,
            page: None,
            page_size: None,
            error: error_msg,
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
            truncated: None,
            search_mode: None,
            old_values: None,
            new_values: None,
        }
    }

    /// explain 执行计划结果
    ///
    /// BATCH10-🟡-1: `truncated` 固定为 `None`（explain 不返回结果集，不存在截断）。
    pub fn explain_result(operation: &str, table: &str, plan: Value) -> Self {
        Self {
            status: "success".into(),
            data: vec![],
            total: None,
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
            explain: Some(plan),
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
