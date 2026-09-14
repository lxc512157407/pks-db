/// DSQP v1.5 响应核心定义
///
/// 本文件仅保留 DsqpResponse 结构体定义、Default 实现以及
/// 最常用的 ok / err 构造方法。其余类型已按职责拆分到同目录下的
/// 兄弟模块中（response_error_code / response_error /
/// response_warning / response_batch / response_builders）。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use crate::protocol_types::response_error::{DsqpError, DsqpSuggestion};
use crate::protocol_types::response_error_code::DsqpErrorCode;
use crate::protocol_types::response_warning::DsqpWarning;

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
    // ── DSQP v1.6 意图闸门（§10.3.16，plan37 S1）──
    /// L2 影响预计算摘要（pending_confirmation 响应携带）：
    /// `{table, estimated_rows, reversibility, delete_mode}`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<Value>,
    /// 确认令牌：客户端原样放入 `meta.confirm_token` 重发同一请求。
    /// 按认证主体作用域隔离 + 绑定操作全值指纹（ADR-039）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_token: Option<String>,
    /// token 过期时刻（RFC 3339；默认 5 分钟 TTL）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    // ── DSQP v1.6 载荷协商（§10.3.16 变更日志 :1843，plan37 S4）──
    /// 回显请求方协商结果：`"arrow"`（None/json = 默认 JSON wire，零变化）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    /// Arrow IPC stream 的 base64（仅 response_format="arrow" 时承载；
    /// 此时 `data` 为空数组——载荷改由本字段承载，见 plan37 S4 缺省设计）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_arrow: Option<String>,
    // ── DSQP v1.6 watch（§2.8 poll 增量游标）──
    /// poll 响应的最新事件游标：客户端下次 poll 作为 `since` 传入。
    /// 缺省（None）不序列化，非 watch 响应 wire 零变化。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_id: Option<u64>,
    // ── DSQP v1.6 变更响应（D3：rows_affected 一等字段）──
    /// 写操作影响的行数（insert/update/delete/upsert 成功响应携带；
    /// saga/pipeline 以 step_results 落账，不设本字段）。缺省不序列化，
    /// 读路径 wire 零变化。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows_affected: Option<u64>,
    // ── DSQP 版本协商回显（spec §10.3.3，plan35）──
    /// 服务端实际协议版本（仅请求显式声明 `protocol_version` 时回显——
    /// 协商驱动；未协商响应不含本字段，wire 零变化，golden 基线不动）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    /// 服务端支持的全操作清单（宏 `all_operation_names()` 派生——单一事实
    /// 源；仅版本协商响应携带）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_operations: Option<Vec<String>>,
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

#[cfg(test)]
mod response_constructor_tests {
    use super::*;
    use crate::error::PksError;
    use crate::protocol_types::response_error::DsqpError;
    use crate::protocol_types::response_error_code::DsqpErrorCode;

    fn row(v: i64) -> HashMap<String, Value> {
        HashMap::from([("v".to_string(), Value::from(v))])
    }

    // === ok 族 ===

    #[test]
    fn ok_basic_shape() {
        let r = DsqpResponse::ok("select", "t", vec![row(1), row(2)], Some(2));
        assert_eq!(r.status, "success");
        assert_eq!(r.data.len(), 2);
        assert_eq!(r.total, Some(2));
        assert_eq!(r.operation, "select");
        assert_eq!(r.table, "t");
        // 可选字段全部缺省
        assert!(r.error.is_none() && r.error_code.is_none() && r.truncated.is_none());
        assert!(r.rows_affected.is_none() && r.warnings.is_empty());
    }

    #[test]
    fn ok_empty_has_no_total() {
        let r = DsqpResponse::ok_empty("delete", "t");
        assert_eq!(r.status, "success");
        assert!(r.data.is_empty());
        assert!(r.total.is_none(), "空响应不带 total");
    }

    #[test]
    fn ok_with_pagination_fields() {
        let r = DsqpResponse::ok_with_pagination("select", "t", vec![row(1)], Some(100), 2, 50);
        assert_eq!(r.page, Some(2));
        assert_eq!(r.page_size, Some(50));
        assert_eq!(r.total, Some(100));
        assert!(r.truncated.is_none(), "分页≠截断");
    }

    #[test]
    fn ok_with_warnings_carries_them() {
        let w = DsqpWarning::ambiguous_field("id", &["a", "b"]);
        let r = DsqpResponse::ok_with_warnings("select", "t", vec![], None, vec![w]);
        assert_eq!(r.warnings.len(), 1);
        assert_eq!(r.warnings[0].code, "AMBIGUOUS_FIELD");
        assert_eq!(r.status, "success", "警告不改变成功状态");
    }

    // === err 族 ===

    #[test]
    fn err_full_shape() {
        let e = DsqpError::new(DsqpErrorCode::Timeout, "waited too long");
        let r = DsqpResponse::err("select", "t", e);
        assert_eq!(r.status, "error");
        assert_eq!(r.error.as_deref(), Some("waited too long"));
        assert_eq!(r.error_code, Some(DsqpErrorCode::Timeout));
        assert_eq!(r.retryable, Some(true), "Timeout 属可重试码");
        assert!(r.data.is_empty());
    }

    #[test]
    fn err_simple_defaults_non_retryable() {
        let r = DsqpResponse::err_simple("insert", "t", DsqpErrorCode::DuplicateKey, "dup");
        assert_eq!(r.status, "error");
        assert_eq!(r.retryable, Some(false));
    }

    #[test]
    fn from_error_maps_codes() {
        // 七类显式映射 + 通配
        let cases: Vec<(PksError, DsqpErrorCode)> = vec![
            (PksError::TableNotFound("x".into()), DsqpErrorCode::TableNotFound),
            (PksError::PermissionDenied("x".into()), DsqpErrorCode::ActionNotAllowed),
            (PksError::InvalidOperation("x".into()), DsqpErrorCode::OperationNotSupported),
            (PksError::DuplicateKey("x".into()), DsqpErrorCode::DuplicateKey),
            (PksError::CapacityExceeded("x".into()), DsqpErrorCode::BatchLimitExceeded),
            (PksError::ValidationError("x".into()), DsqpErrorCode::InvalidRequest),
            (PksError::Io(std::io::Error::other("x")), DsqpErrorCode::EngineError),
        ];
        for (pe, want) in &cases {
            let r = DsqpResponse::from_error("op", "t", &pe);
            assert_eq!(r.error_code, Some(want.clone()), "{pe} 应映射 {want:?}");
            assert_eq!(r.status, "error");
        }
    }

    #[test]
    fn from_error_message_preserved() {
        let r = DsqpResponse::from_error("op", "t", &PksError::TableNotFound("ghost".into()));
        let msg = r.error.unwrap();
        assert!(msg.contains("ghost"), "错误消息应含原始信息：{msg}");
    }

    // === dry_run ===

    #[test]
    fn dry_run_valid_has_no_error() {
        let r = DsqpResponse::dry_run_result(true, vec![], vec![], "t");
        assert_eq!(r.status, "success");
        assert_eq!(r.valid, Some(true));
        assert!(r.error.is_none());
    }

    #[test]
    fn dry_run_invalid_exposes_errors() {
        // A-83-3：errors 不被吞掉
        let errs = vec![Value::from("bad field")];
        let r = DsqpResponse::dry_run_result(false, errs, vec![], "t");
        assert_eq!(r.status, "error");
        assert_eq!(r.valid, Some(false));
        let msg = r.error.expect("校验失败必须有 error");
        assert!(msg.contains("bad field") || msg.contains("1"), "错误详情应暴露：{msg}");
    }

    #[test]
    fn dry_run_invalid_empty_errors_generic_message() {
        let r = DsqpResponse::dry_run_result(false, vec![], vec![], "t");
        assert_eq!(r.error.as_deref(), Some("Validation failed"));
    }

    // === explain / pending_confirmation ===

    #[test]
    fn explain_result_shape() {
        let r = DsqpResponse::explain_result("explain", "t", serde_json::json!({"steps": 3}));
        assert!(r.explain.is_some());
        assert_eq!(r.explain.unwrap()["steps"], 3);
        assert_eq!(r.status, "success");
    }

    #[test]
    fn pending_confirmation_third_status() {
        let r = DsqpResponse::pending_confirmation(
            "delete",
            "t",
            serde_json::json!({"estimated_rows": 100}),
            "tok-123".into(),
            "2026-09-15T00:00:00Z".into(),
        );
        assert_eq!(r.status, "pending_confirmation", "意图闸门是第三态，非 error");
        assert_eq!(r.confirm_token.as_deref(), Some("tok-123"));
        assert_eq!(r.impact.unwrap()["estimated_rows"], 100);
        assert!(r.error.is_none(), "待确认不是错误");
        assert_eq!(r.retryable, Some(false));
    }

    // === Default 与 serde wire ===

    #[test]
    fn default_is_success_empty() {
        let r = DsqpResponse::default();
        assert_eq!(r.status, "success");
        assert!(r.data.is_empty());
    }

    #[test]
    fn serde_omits_none_fields() {
        // wire 零变化承诺：缺省字段不序列化
        let r = DsqpResponse::ok_empty("select", "t");
        let json = serde_json::to_value(&r).unwrap();
        assert!(json.get("total").is_none());
        assert!(json.get("error").is_none());
        assert!(json.get("truncated").is_none());
        assert!(json.get("rows_affected").is_none());
        assert!(json.get("warnings").is_none(), "空 warnings 不上线");
        assert_eq!(json["status"], "success");
    }

    #[test]
    fn serde_roundtrip_with_data() {
        let r = DsqpResponse::ok("select", "t", vec![row(42)], Some(1));
        let json = serde_json::to_string(&r).unwrap();
        let back: DsqpResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.status, "success");
        assert_eq!(back.data.len(), 1);
        assert_eq!(back.data[0]["v"], 42);
        assert_eq!(back.total, Some(1));
    }
}
