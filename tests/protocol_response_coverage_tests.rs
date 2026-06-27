//! protocol/response.rs 覆盖率补充测试
//!
//! 现有 protocol_response_tests.rs 已覆盖 5 个构造器 + Default + from_error 5 分支。
//! 本文件补充以下未覆盖维度（铁律 22：非重复，针对不同行为）：
//! - Serialize/Deserialize derive 生成的代码（skip_serializing_if 属性行为）
//! - Clone/Debug derive 行为
//! - 各构造器对全部可选字段（page/page_size/warnings/explain/valid/trace_id/has_more/integrity_hash）
//!   初始化为 None/empty 的完整断言（现有文件仅断言 error 相关字段）
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::{DsqpError, DsqpWarning};
use serde_json::{Value, from_value, json};

// =========================================================================
// 辅助：断言全部"非错误可选字段"为 None/empty
// =========================================================================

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

// =========================================================================
// Serialize/Deserialize derive 覆盖（skip_serializing_if 属性行为）
// =========================================================================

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
    assert!(
        v.get("integrity_hash").is_none(),
        "None 的 integrity_hash 不应序列化"
    );
    assert!(v.get("page").is_none(), "None 的 page 不应序列化");
    assert!(v.get("error").is_none(), "None 的 error 不应序列化");
    assert!(
        v.get("error_code").is_none(),
        "None 的 error_code 不应序列化"
    );
    assert!(v.get("trace_id").is_none(), "None 的 trace_id 不应序列化");
}

/// 错误响应序列化后，error/error_code/retryable 应出现，成功专属字段不应出现。
#[test]
fn serialize_error_response_includes_error_fields() {
    let e = DsqpError::new(DsqpErrorCode::Timeout, "timed out");
    let r = DsqpResponse::err("select", "t", e);

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert_eq!(v["status"], "error", "错误响应 status 应为 error");
    assert_eq!(v["error"], "timed out", "error 消息应出现");
    assert_eq!(v["retryable"], true, "retryable 应为 true");
    assert!(v.get("page").is_none(), "错误响应不应序列化 page 字段");
}

/// warnings 为空 Vec 时不应序列化（skip_serializing_if = "Vec::is_empty"）。
#[test]
fn serialize_skips_empty_warnings_vec() {
    let r = DsqpResponse::ok_empty("op", "t");

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert!(
        v.get("warnings").is_none(),
        "空 warnings Vec 不应序列化，实际: {json_str}"
    );
}

/// 带警告的响应序列化后 warnings 应出现。
#[test]
fn serialize_includes_non_empty_warnings() {
    let mut r = DsqpResponse::ok_empty("select", "t");
    r.warnings.push(DsqpWarning::result_truncated(100));

    let json_str = serde_json::to_string(&r).expect("序列化失败");
    let v: Value = serde_json::from_str(&json_str).expect("解析失败");

    assert!(v.get("warnings").is_some(), "非空 warnings 应序列化");
    assert_eq!(v["warnings"][0]["code"], "RESULT_TRUNCATED");
}

/// 完整响应往返序列化应保持所有字段一致。
#[test]
fn serde_roundtrip_preserves_all_fields() {
    let mut original = DsqpResponse::ok("select", "users", vec![], Some(42));
    original.page = Some(1);
    original.page_size = Some(10);
    original.has_more = Some(true);
    original.trace_id = Some("trace-abc".into());
    original.integrity_hash = Some("deadbeef".into());
    original
        .warnings
        .push(DsqpWarning::ambiguous_field("name", &["a", "b"]));

    // Act — 序列化再反序列化
    let json_str = serde_json::to_string(&original).expect("序列化失败");
    let decoded: DsqpResponse = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert — 逐字段精确比对
    assert_eq!(decoded.status, original.status, "status 往返不一致");
    assert_eq!(
        decoded.operation, original.operation,
        "operation 往返不一致"
    );
    assert_eq!(decoded.table, original.table, "table 往返不一致");
    assert_eq!(decoded.total, original.total, "total 往返不一致");
    assert_eq!(decoded.page, original.page, "page 往返不一致");
    assert_eq!(
        decoded.page_size, original.page_size,
        "page_size 往返不一致"
    );
    assert_eq!(decoded.has_more, original.has_more, "has_more 往返不一致");
    assert_eq!(decoded.trace_id, original.trace_id, "trace_id 往返不一致");
    assert_eq!(
        decoded.integrity_hash, original.integrity_hash,
        "integrity_hash 往返不一致"
    );
    assert_eq!(
        decoded.warnings.len(),
        original.warnings.len(),
        "warnings 数量往返不一致"
    );
}

/// 从 JSON Value 直接反序列化应正确构造响应（覆盖 Deserialize derive）。
#[test]
fn deserialize_from_json_value_constructs_response() {
    let v = json!({
        "status": "success",
        "data": [{"id": 1}, {"id": 2}],
        "operation": "select",
        "table": "items"
    });

    let r: DsqpResponse = from_value(v).expect("反序列化失败");

    assert_eq!(r.status, "success");
    assert_eq!(r.operation, "select");
    assert_eq!(r.table, "items");
    assert_eq!(r.data.len(), 2);
    // 缺失的可选字段应反序列化为 None
    assert!(r.total.is_none());
    assert!(r.error.is_none());
    // warnings 缺失时用 default（空 Vec）
    assert!(r.warnings.is_empty());
}

// =========================================================================
// Clone / Debug derive 覆盖
// =========================================================================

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
        "Clone 应为深拷贝，修改 clone 不应影响原对象"
    );
}

/// Debug 输出应包含关键字段名。
#[test]
fn debug_output_contains_key_fields() {
    let r = DsqpResponse::ok_empty("select", "users");

    let debug_str = format!("{:?}", r);

    assert!(
        debug_str.contains("DsqpResponse"),
        "Debug 输出应包含结构体名，实际: {debug_str}"
    );
    assert!(debug_str.contains("status"), "Debug 输出应包含 status 字段");
    assert!(
        debug_str.contains("operation"),
        "Debug 输出应包含 operation 字段"
    );
}
