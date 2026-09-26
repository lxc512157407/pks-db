use super::*;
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
        }
    }

    /// 从 PksError 构造错误响应（统一 error_code 映射）
    ///
    /// BATCH10-🟡-1: 委托 `err_simple` 构造，不携带 `truncated`。
    pub fn from_error(operation: &str, table: &str, e: &crate::error::PksError) -> Self {
        use crate::protocol_types::response_error_code::DsqpErrorCode;
        let code = match e {
            crate::error::PksError::TableNotFound(_) => DsqpErrorCode::TableNotFound,
            crate::error::PksError::PermissionDenied(_) => DsqpErrorCode::ActionNotAllowed,
            crate::error::PksError::InvalidOperation(_) => DsqpErrorCode::OperationNotSupported,
            crate::error::PksError::DuplicateKey(_) => DsqpErrorCode::DuplicateKey,
            // §10.3.4：批量/资源上限超限 → BATCH_LIMIT_EXCEEDED（4xx 不可重试；
            // 此前落入通配 ENGINE_ERROR，AI 无法程序化区分"改请求可解"）
            crate::error::PksError::CapacityExceeded(_) => DsqpErrorCode::BatchLimitExceeded,
            crate::error::PksError::ValidationError(_) => DsqpErrorCode::InvalidRequest,
            _ => DsqpErrorCode::EngineError,
        };
        Self::err_simple(operation, table, code, &e.to_string())
    }

    // ── 扩展构造器（Plan34 S4 随 DsqpResponse 从 src/protocol/response_builders.rs 随迁——
    //    固有 impl 必须与类型同 crate，原位 impl 随类型下沉）──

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
            let details: Vec<String> = errors
                .get(..max_detail)
                .unwrap_or(&[])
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
        // spec §预校验模式（dry_run）响应契约：{valid, errors:[...], warnings:[]}——
        // errors 须为结构化数组（每元素 {field, message, suggestion}）。
        // A-83-3 只把 errors 文本化进 error 字段（"N error(s): [...]"），结构化
        // 载体缺失。v1.6 对拍（dsqp e2e batch3）实锚后补：data 行承载 errors
        // 数组（每错一行，DsqpResponse.data 的行形即 Value）。
        let data_payload: Vec<HashMap<String, serde_json::Value>> = errors
            .iter()
            .cloned()
            .map(|e| {
                let mut row = HashMap::new();
                row.insert("issue".to_string(), e);
                row
            })
            .collect();
        Self {
            status: if valid { "success" } else { "error" }.into(),
            data: data_payload,
            total: Some(errors.len() as u64),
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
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
            impact: None,
            confirm_token: None,
            expires_at: None,
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
        }
    }

    /// 构造 `pending_confirmation` 响应（DSQP v1.6 §10.3.16 L2 挑战）。
    ///
    /// `status = "pending_confirmation"`（success/error 之外的第三态）；
    /// `impact` 为影响预计算摘要（table/estimated_rows/reversibility/delete_mode）；
    /// 客户端将 `confirm_token` 原样放入 `meta.confirm_token` 重发同一请求；
    /// `expires_at` 为 token 过期时刻（RFC 3339）。提示语走 `message` 字段。
    pub fn pending_confirmation(
        operation: &str,
        table: &str,
        impact: Value,
        confirm_token: String,
        expires_at: String,
    ) -> Self {
        Self {
            status: "pending_confirmation".into(),
            data: vec![],
            total: None,
            operation: operation.into(),
            table: table.into(),
            integrity_hash: None,
            page: None,
            page_size: None,
            error: None,
            error_code: None,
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
            impact: Some(impact),
            confirm_token: Some(confirm_token),
            expires_at: Some(expires_at),
            response_format: None,
            data_arrow: None,
            latest_id: None,
            rows_affected: None,
            protocol_version: None,
            supported_operations: None,
        }
    }
}
