//! protocol::response 不变量（铁律 29 阶段 2 加固）
//! DsqpResponse::err 携带 code + retryable 与 code.retryable() 一致；
//! from_error 的 PksError→DsqpErrorCode 映射稳定；ok 保留 data。

use pks_db::error::PksError;
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_error::DsqpError;
use pks_db::protocol::response_error_code::DsqpErrorCode;
use serde_json::json;

/// 覆盖可重试与不可重试两类的代表样本。
fn sample_codes() -> Vec<DsqpErrorCode> {
    vec![
        DsqpErrorCode::Timeout,          // retryable
        DsqpErrorCode::RateLimited,      // retryable
        DsqpErrorCode::CacheStale,       // retryable
        DsqpErrorCode::TableNotFound,    // not retryable
        DsqpErrorCode::InvalidRequest,   // not retryable
        DsqpErrorCode::NotNullViolation, // not retryable
    ]
}

#[test]
fn err_response_code_and_retryability_are_consistent() {
    // 不变量 1：err 响应的 error_code 与 retryable 必与源 code 一致
    for code in sample_codes() {
        let r = DsqpResponse::err("op", "t", DsqpError::new(code.clone(), "msg"));
        assert_eq!(r.error_code, Some(code.clone()));
        assert_eq!(r.retryable, Some(code.retryable()));
        assert_eq!(r.status, "error");
        assert_eq!(r.error.as_deref(), Some("msg"));
    }
}

#[test]
fn from_error_maps_pkserror_to_stable_codes() {
    // 不变量 2：PksError → DsqpErrorCode 映射稳定
    let cases: Vec<(PksError, DsqpErrorCode)> = vec![
        (
            PksError::TableNotFound("x".into()),
            DsqpErrorCode::TableNotFound,
        ),
        (
            PksError::PermissionDenied("x".into()),
            DsqpErrorCode::ActionNotAllowed,
        ),
        (
            PksError::InvalidOperation("x".into()),
            DsqpErrorCode::OperationNotSupported,
        ),
        (
            PksError::ValidationError("x".into()),
            DsqpErrorCode::InvalidRequest,
        ),
        (
            PksError::ConfigError("x".into()),
            DsqpErrorCode::EngineError,
        ), // 兜底
    ];
    for (err, expect) in cases {
        let r = DsqpResponse::from_error("op", "t", &err);
        assert_eq!(r.error_code, Some(expect), "{:?} 映射不一致", err);
        assert_eq!(r.status, "error");
    }
}

#[test]
fn ok_response_preserves_data_and_total() {
    // 不变量 3：ok 保留传入 data 与 total，状态为 success
    let mut row = std::collections::HashMap::new();
    row.insert("id".into(), json!(1));
    let r = DsqpResponse::ok("select", "t", vec![row.clone()], Some(7));
    assert_eq!(r.status, "success");
    assert_eq!(r.total, Some(7));
    assert_eq!(r.data.len(), 1);
    assert_eq!(r.data[0].get("id"), Some(&json!(1)));
    assert!(r.error.is_none() && r.error_code.is_none());
}
