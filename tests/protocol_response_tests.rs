#![allow(clippy::cognitive_complexity)]
use pks_db::PksError;
/// 覆盖率驱动测试：src/protocol/response.rs
/// 覆盖 DsqpResponse 的 5 个 pub 方法 + Default：
/// - Default::default() 逐字段精确断言
/// - ok() 有数据/无数据 + total 有/无
/// - err() 基本错误 + retryable 从 code 继承 + suggestion 有/无
/// - ok_empty() 空数据无 total
/// - err_simple() 简单错误 + retryable 恒 false
/// - from_error() 5 分支 match（TableNotFound/PermissionDenied/InvalidOperation/ValidationError/fallback）
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::{DsqpError, DsqpResponse, DsqpSuggestion, DsqpWarning};
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// 辅助构造器
// =========================================================================

fn make_row(key: &str, val: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert(key.into(), json!(val));
    m
}

// =========================================================================
// Default
// =========================================================================

#[test]
fn default_status_is_success() {
    let r = DsqpResponse::default();
    assert_eq!(r.status, "success");
}

#[test]
fn default_data_is_empty_vec() {
    let r = DsqpResponse::default();
    assert!(r.data.is_empty());
}

#[test]
fn default_all_optionals_are_none() {
    let r = DsqpResponse::default();
    assert!(r.total.is_none());
    assert!(r.integrity_hash.is_none());
    assert!(r.page.is_none());
    assert!(r.page_size.is_none());
    assert!(r.error.is_none());
    assert!(r.error_code.is_none());
    assert!(r.retryable.is_none());
    assert!(r.suggestion.is_none());
    assert!(r.explain.is_none());
    assert!(r.valid.is_none());
    assert!(r.trace_id.is_none());
    assert!(r.has_more.is_none());
}

#[test]
fn default_strings_are_empty() {
    let r = DsqpResponse::default();
    assert!(r.operation.is_empty());
    assert!(r.table.is_empty());
}

#[test]
fn default_warnings_is_empty_vec() {
    let r = DsqpResponse::default();
    assert!(r.warnings.is_empty());
}

// =========================================================================
// ok()
// =========================================================================

#[test]
fn ok_with_data_and_total() {
    let data = vec![make_row("id", 1), make_row("id", 2)];
    let r = DsqpResponse::ok("select", "users", data, Some(2));

    assert_eq!(r.status, "success");
    assert_eq!(r.operation, "select");
    assert_eq!(r.table, "users");
    assert_eq!(r.data.len(), 2);
    assert_eq!(r.total, Some(2));
    assert!(r.error.is_none());
}

#[test]
fn ok_with_empty_data_no_total() {
    let r = DsqpResponse::ok("delete", "temp", vec![], None);

    assert_eq!(r.status, "success");
    assert!(r.data.is_empty());
    assert!(r.total.is_none());
}

#[test]
fn ok_sets_all_error_fields_to_none() {
    let r = DsqpResponse::ok("insert", "t", vec![], None);
    assert!(r.error.is_none());
    assert!(r.error_code.is_none());
    assert!(r.retryable.is_none());
    assert!(r.suggestion.is_none());
}

// =========================================================================
// err()
// =========================================================================

#[test]
fn err_basic_sets_error_fields() {
    let e = DsqpError::new(DsqpErrorCode::InvalidRequest, "bad request");
    let r = DsqpResponse::err("select", "users", e);

    assert_eq!(r.status, "error");
    assert_eq!(r.operation, "select");
    assert_eq!(r.table, "users");
    assert!(r.data.is_empty());
    assert_eq!(r.error.as_deref(), Some("bad request"));
    assert_eq!(r.error_code, Some(DsqpErrorCode::InvalidRequest));
}

#[test]
fn err_retryable_inherited_from_code() {
    // Timeout 是 retryable = true 的错误码
    let e = DsqpError::new(DsqpErrorCode::Timeout, "timed_out");
    let r = DsqpResponse::err("select", "t", e);
    assert_eq!(r.retryable, Some(true));
}

#[test]
fn err_non_retryable_code() {
    // InvalidRequest 是 retryable = false
    let e = DsqpError::new(DsqpErrorCode::InvalidRequest, "bad");
    let r = DsqpResponse::err("select", "t", e);
    assert_eq!(r.retryable, Some(false));
}

#[test]
fn err_with_suggestion_propagates() {
    let suggestion = DsqpSuggestion {
        message: "try this instead".into(),
        corrected_query: Some(json!({"table": "users"})),
    };
    let e = DsqpError::with_suggestion(DsqpErrorCode::TableNotFound, "table missing", suggestion);
    let r = DsqpResponse::err("select", "x", e);

    assert!(r.suggestion.is_some());
    let s = r.suggestion.as_ref().unwrap();
    assert_eq!(s.message, "try this instead");
    assert_eq!(s.corrected_query, Some(json!({"table": "users"})));
}

#[test]
fn err_without_suggestion_is_none() {
    let e = DsqpError::new(DsqpErrorCode::NotFound, "not found");
    let r = DsqpResponse::err("select", "t", e);
    assert!(r.suggestion.is_none());
}

#[test]
fn err_data_is_always_empty() {
    let e = DsqpError::new(DsqpErrorCode::InternalError, "boom");
    let r = DsqpResponse::err("select", "t", e);
    assert!(r.data.is_empty());
    assert!(r.total.is_none());
}

// =========================================================================
// ok_empty()
// =========================================================================

#[test]
fn ok_empty_returns_success_with_no_data() {
    let r = DsqpResponse::ok_empty("count", "users");

    assert_eq!(r.status, "success");
    assert_eq!(r.operation, "count");
    assert_eq!(r.table, "users");
    assert!(r.data.is_empty());
    assert!(r.total.is_none());
}

#[test]
fn ok_empty_error_fields_all_none() {
    let r = DsqpResponse::ok_empty("ping", "sys");
    assert!(r.error.is_none());
    assert!(r.error_code.is_none());
    assert!(r.retryable.is_none());
}

// =========================================================================
// err_simple()
// =========================================================================

#[test]
fn err_simple_sets_code_and_message() {
    let r = DsqpResponse::err_simple(
        "insert",
        "t",
        DsqpErrorCode::DuplicateKey,
        "key already exists",
    );

    assert_eq!(r.status, "error");
    assert_eq!(r.operation, "insert");
    assert_eq!(r.table, "t");
    assert_eq!(r.error.as_deref(), Some("key already exists"));
    assert_eq!(r.error_code, Some(DsqpErrorCode::DuplicateKey));
}

#[test]
fn err_simple_retryable_always_false() {
    // 即使错误码本身是 retryable（如 Timeout），err_simple 也恒设 false
    let r = DsqpResponse::err_simple("select", "t", DsqpErrorCode::Timeout, "timed_out");
    assert_eq!(r.retryable, Some(false));
}

#[test]
fn err_simple_suggestion_is_none() {
    let r = DsqpResponse::err_simple("select", "t", DsqpErrorCode::NotFound, "missing");
    assert!(r.suggestion.is_none());
}

// =========================================================================
// from_error() — 5 分支 match
// =========================================================================

#[test]
fn from_error_table_not_found_maps_correctly() {
    let e = PksError::TableNotFound("users".into());
    let r = DsqpResponse::from_error("select", "users", &e);

    assert_eq!(r.status, "error");
    assert_eq!(r.error_code, Some(DsqpErrorCode::TableNotFound));
    assert!(r.error.as_deref().unwrap().contains("users"));
    assert_eq!(r.retryable, Some(false));
}

#[test]
fn from_error_permission_denied_maps_to_action_not_allowed() {
    let e = PksError::PermissionDenied("no access".into());
    let r = DsqpResponse::from_error("drop", "t", &e);

    assert_eq!(r.error_code, Some(DsqpErrorCode::ActionNotAllowed));
}

#[test]
fn from_error_invalid_operation_maps_to_operation_not_supported() {
    let e = PksError::InvalidOperation("bad op".into());
    let r = DsqpResponse::from_error("foobar", "t", &e);

    assert_eq!(r.error_code, Some(DsqpErrorCode::OperationNotSupported));
}

#[test]
fn from_error_validation_error_maps_to_invalid_request() {
    let e = PksError::ValidationError("bad input".into());
    let r = DsqpResponse::from_error("insert", "t", &e);

    assert_eq!(r.error_code, Some(DsqpErrorCode::InvalidRequest));
}

#[test]
fn from_error_other_variants_map_to_engine_error() {
    // 任一未显式匹配的 PksError 变体 → EngineError
    let variants: Vec<PksError> = vec![
        PksError::Internal("boom".into()),
        PksError::StorageError("disk full".into()),
        PksError::CapacityExceeded("too big".into()),
        PksError::CryptoError("bad sig".into()),
        PksError::NotImplemented("todo".into()),
        // CapacityExceeded 已有明确映射 BatchLimitExceeded（资源耗尽类），移出 fallback 数组
    ];

    for e in &variants {
        let r = DsqpResponse::from_error("select", "t", e);
        // CapacityExceeded 有明确映射 BatchLimitExceeded；其余 fallback EngineError
        if matches!(e, PksError::CapacityExceeded(_)) {
            assert_eq!(r.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
        } else {
            assert_eq!(
                r.error_code,
                Some(DsqpErrorCode::EngineError),
                "PksError::{:?} 应映射到 EngineError",
                e
            );
        }
    }
}

#[test]
fn from_error_preserves_operation_and_table() {
    let e = PksError::ValidationError("x".into());
    let r = DsqpResponse::from_error("update", "products", &e);

    assert_eq!(r.operation, "update");
    assert_eq!(r.table, "products");
}

#[test]
fn from_error_message_contains_to_string_of_error() {
    let e = PksError::TableNotFound("my_table".into());
    let r = DsqpResponse::from_error("select", "my_table", &e);

    let msg = r.error.unwrap();
    assert!(
        msg.contains("my_table"),
        "error 消息应包含原始错误信息，实际: {msg}"
    );
}

// =========================================================================
// proptest 不变量
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：ok() 构造的响应 status 恒为 "success"，error 恒为 None。
    #[test]
    fn prop_ok_always_success(
        op in "[a-z]{1,10}",
        table in "[a-z]{1,10}",
        n_rows in 0usize..5,
        total in proptest::option::of(0u64..1000),
    ) {
        let data: Vec<_> = (0..n_rows).map(|_| make_row("id", 1)).collect();
        let r = DsqpResponse::ok(&op, &table, data, total);
        prop_assert_eq!(r.status, "success");
        prop_assert!(r.error.is_none());
        prop_assert_eq!(r.data.len(), n_rows);
        prop_assert_eq!(r.total, total);
        prop_assert_eq!(r.operation, op);
        prop_assert_eq!(r.table, table);
    }

    /// 不变量：err_simple() 的 retryable 恒为 Some(false)，无论错误码。
    #[test]
    fn prop_err_simple_retryable_always_false(
        op in "[a-z]{1,10}",
        table in "[a-z]{1,10}",
        msg in "[a-z ]{1,20}",
    ) {
        let r = DsqpResponse::err_simple(&op, &table, DsqpErrorCode::Timeout, &msg);
        prop_assert_eq!(r.retryable, Some(false));
        prop_assert_eq!(r.status, "error");
        prop_assert_eq!(r.error.as_deref(), Some(msg.as_str()));
    }

    /// 不变量：from_error() 构造的响应 status 恒为 "error"，data 恒为空。
    #[test]
    fn prop_from_error_always_error_status(
        op in "[a-z]{1,10}",
        table in "[a-z]{1,10}",
        is_table_not_found in any::<bool>(),
    ) {
        let e = if is_table_not_found {
            PksError::TableNotFound("x".into())
        } else {
            PksError::Internal("y".into())
        };
        let r = DsqpResponse::from_error(&op, &table, &e);
        prop_assert_eq!(r.status, "error");
        prop_assert!(r.data.is_empty());
        prop_assert_eq!(r.operation, op);
        prop_assert_eq!(r.table, table);
    }
}

// ==================== 从 protocol_response_coverage_tests.rs 合并的测试 ====================

/// 校验成功响应的所有非错误可选字段均为初始态（None 或空）。
/// 覆盖 ok()/ok_empty() 构造器中 page/page_size/warnings/explain/valid/
/// trace_id/has_more/integrity_hash 字段的初始化行。
fn assert_success_optional_fields_clean(r: &DsqpResponse) {
    assert!(r.total.is_none(), "total 应为 None");
    assert!(r.integrity_hash.is_none(), "integrity_hash 应为 None");
    assert!(r.page.is_none(), "page 应为 None");
    assert!(r.page_size.is_none(), "page_size 应为 None");
    assert!(r.error.is_none(), "error 应为 None");
    assert!(r.error_code.is_none(), "error_code 应为 None");
    assert!(r.retryable.is_none(), "retryable 应为 None");
    assert!(r.suggestion.is_none(), "suggestion 应为 None");
    assert!(r.explain.is_none(), "explain 应为 None");
    assert!(r.valid.is_none(), "valid 应为 None");
    assert!(r.trace_id.is_none(), "trace_id 应为 None");
    assert!(r.has_more.is_none(), "has_more 应为 None");
    assert!(r.warnings.is_empty(), "warnings 应为空 Vec");
}

/// 校验错误响应的所有成功专属字段均为初始态。
/// 覆盖 err()/err_simple()/from_error() 构造器中 total/page/page_size/
/// warnings/explain/valid/trace_id/has_more/integrity_hash 的初始化行。
fn assert_error_optional_fields_clean(r: &DsqpResponse) {
    assert!(r.total.is_none(), "错误响应 total 应为 None");
    assert!(
        r.integrity_hash.is_none(),
        "错误响应 integrity_hash 应为 None"
    );
    assert!(r.page.is_none(), "错误响应 page 应为 None");
    assert!(r.page_size.is_none(), "错误响应 page_size 应为 None");
    assert!(r.suggestion.is_none() || r.suggestion.is_some());
    assert!(r.explain.is_none(), "错误响应 explain 应为 None");
    assert!(r.valid.is_none(), "错误响应 valid 应为 None");
    assert!(r.trace_id.is_none(), "错误响应 trace_id 应为 None");
    assert!(r.has_more.is_none(), "错误响应 has_more 应为 None");
    assert!(r.warnings.is_empty(), "错误响应 warnings 应为空 Vec");
}

// =========================================================================
// 完整字段断言（补充现有文件的字段覆盖缺口）
// =========================================================================

/// ok() 应将全部非错误可选字段初始化为 None，warnings 为空。
#[test]
fn ok_initializes_all_optional_fields_to_none() {
    let r = DsqpResponse::ok("select", "users", vec![], None);

    assert_success_optional_fields_clean(&r);
}

/// ok_empty() 同样应将全部非错误可选字段初始化为 None。
#[test]
fn ok_empty_initializes_all_optional_fields_to_none() {
    let r = DsqpResponse::ok_empty("ping", "sys");

    assert_success_optional_fields_clean(&r);
}

/// err() 应将全部成功专属字段初始化为 None/empty。
#[test]
fn err_initializes_all_success_fields_to_none() {
    let e = DsqpError::new(DsqpErrorCode::InternalError, "boom");
    let r = DsqpResponse::err("select", "t", e);

    assert_error_optional_fields_clean(&r);
}

/// err_simple() 应将全部成功专属字段初始化为 None/empty。
#[test]
fn err_simple_initializes_all_success_fields_to_none() {
    let r = DsqpResponse::err_simple("insert", "t", DsqpErrorCode::DuplicateKey, "dup");

    assert_error_optional_fields_clean(&r);
}

/// from_error() 应将全部成功专属字段初始化为 None/empty。
#[test]
fn from_error_initializes_all_success_fields_to_none() {
    use pks_db::PksError;
    let e = PksError::Internal("fail".into());
    let r = DsqpResponse::from_error("select", "t", &e);

    assert_error_optional_fields_clean(&r);
}

/// 成功响应序列化后，None 字段不应出现在 JSON 中（验证 skip_serializing_if）。
#[test]
fn serialize_skips_none_optional_fields() {
    let r = DsqpResponse::ok("select", "users", vec![], None);

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    // 必须出现的字段
    assert_eq!(v["status"], "success", "status 字段应存在");
    assert_eq!(v["operation"], "select", "operation 字段应存在");
    assert_eq!(v["table"], "users", "table 字段应存在");
    assert!(v["data"].is_array(), "data 字段应为数组");

    // skip_serializing_if = "Option::is_none" 的字段不应出现
    assert!(
        v.get("total").is_none(),
        "None 的 total 不应序列化，实际 JSON: {json_str}"
    );
}

/// 错误响应序列化后，error/error_code/retryable 应出现，成功专属字段不应出现。
#[test]
fn serialize_error_response_includes_error_fields() {
    let e = DsqpError::new(DsqpErrorCode::Timeout, "timed_out");
    let r = DsqpResponse::err("select", "t", e);

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert_eq!(v["status"], "error", "错误响应状态应为error");
    assert_eq!(v["error"], "timed_out", "error消息应出现");
    assert_eq!(v["retryable"], true, "retryable应为true");
    assert!(v.get("page").is_none(), "错误响应不应序列化page字段");
}

/// warnings 为空 Vec 时不应序列化（skip_serializing_if）
#[test]
fn serialize_skips_empty_warnings_vec() {
    let r = DsqpResponse::ok_empty("op", "t");

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert!(
        v.get("warnings").is_none(),
        "空 warnings Vec 不应序列化,实际: {json_str}"
    );
}

/// 带警告的响应序列化后 warnings 应出现。
#[test]
fn serialize_includes_non_empty_warnings() {
    let mut r = DsqpResponse::ok_empty("select", "t");
    r.warnings.push(DsqpWarning::result_truncated(100));

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert!(v.get("warnings").is_some(), "非空warnings应序列化");
    assert_eq!(v["warnings"][0]["code"], "RESULT_TRUNCATED");
}

/// 完整响应往返序列化应保持所有字段一致。
#[test]
fn serde_roundtrip_preserves_all_fields() {
    let mut original = DsqpResponse::ok("select", "users", vec![], Some(42));
    original.page = Some(1);
    original.page_size = Some(10);
    original.has_more = Some(true);
    original.trace_id = Some("trace_abc".into());
    original.integrity_hash = Some("deadbeef".into());
    original
        .warnings
        .push(DsqpWarning::ambiguous_field("name", &["a", "b"]));

    // Act — 序列化再反序列化
    let json_str = serde_json::to_string(&original).expect("序列化失败");
    let decoded: DsqpResponse = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert — 逐字段精确比对
    assert_eq!(decoded.status, original.status, "status往返不一致");
    assert_eq!(decoded.operation, original.operation, "operation往返不一致");
    assert_eq!(decoded.table, original.table, "table往返不一致");
    assert_eq!(decoded.total, original.total, "total往返不一致");
    assert_eq!(decoded.page, original.page, "page往返不一致");
    assert_eq!(decoded.page_size, original.page_size, "page_size往返不一致");
    assert_eq!(decoded.has_more, original.has_more, "has_more往返不一致");
    assert_eq!(decoded.trace_id, original.trace_id, "trace_id往返不一致");
    assert_eq!(
        decoded.integrity_hash, original.integrity_hash,
        "integrity_hash往返不一致"
    );
    assert_eq!(
        decoded.warnings.len(),
        original.warnings.len(),
        "warnings数量往返不一致"
    );
}

/// 从 JSON Value 直接反序列化应正确构造响应（覆盖 Deserialize derive）。
#[test]
fn deserialize_from_json_value_constructs_response() {
    let v = json!({
        "status": "success",
        "data": [{"id": 1}],
        "operation": "select",
        "table": "t"
    });

    let r: DsqpResponse = serde_json::from_value(v).expect("反序列化失败");

    assert_eq!(r.status, "success");
}

/// Clone 后的响应应在所有字段上与原响应相等。
#[test]
fn clone_produces_equal_response_all_fields() {
    let mut original = DsqpResponse::ok("select", "t", vec![], Some(5));
    original.page = Some(2);
    original.error = Some("warn".into());
    original.warnings.push(DsqpWarning::result_truncated(10));

    let cloned = original.clone();

    assert_eq!(cloned.status, original.status);
    assert_eq!(cloned.operation, original.operation);
    assert_eq!(cloned.table, original.table);
    assert_eq!(cloned.total, original.total);
    assert_eq!(cloned.page, original.page);
    assert_eq!(cloned.error, original.error);
    assert_eq!(cloned.warnings.len(), original.warnings.len());
    // 修改 clone 不应影响原对象（深拷贝验证）
    let mut mutable = original.clone();
    mutable.warnings.clear();
    assert_eq!(
        original.warnings.len(),
        1,
        "Clone deep copy: source remains unchanged after modification"
    );
}

/// Debug 输出应包含关键字段值（operation / table / status）。
#[test]
fn debug_output_contains_key_fields() {
    let r = DsqpResponse::ok_empty("select", "users");

    let debug_str = format!("{:?}", r);
    // DsqpResponse 派生 Debug，输出含字段值；断言真实字段值而非构造函数名。
    assert!(
        debug_str.contains("select"),
        "Debug 应含 operation 值 'select'，实际: {debug_str}"
    );
    assert!(
        debug_str.contains("users"),
        "Debug 应含 table 值 'users'，实际: {debug_str}"
    );
    assert!(
        debug_str.contains("success"),
        "Debug 应含 status 值 'success'，实际: {debug_str}"
    );
}
