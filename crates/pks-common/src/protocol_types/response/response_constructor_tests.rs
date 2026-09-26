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

