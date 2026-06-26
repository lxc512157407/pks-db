/// 第10轮：Error 错误处理测试
use pks_db::error::PksError;
use pks_db::protocol::{DsqpError, DsqpErrorCode, DsqpSuggestion};
use serde_json::json;

#[test]
fn test_dsqp_error_new() {
    let e = DsqpError::new(DsqpErrorCode::TableNotFound, "missing");
    assert_eq!(e.code, DsqpErrorCode::TableNotFound);
    assert_eq!(e.message, "missing");
    assert!(e.detail.is_none());
    assert!(e.suggestion.is_none());
}

#[test]
fn test_dsqp_error_with_detail() {
    let e = DsqpError::with_detail(DsqpErrorCode::InvalidFilter, "bad", json!({"f": "age"}));
    assert!(e.detail.is_some());
}

#[test]
fn test_dsqp_error_with_suggestion() {
    let s = DsqpSuggestion {
        message: "fix".into(),
        corrected_query: Some(json!({})),
    };
    let e = DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "bad", s);
    assert!(e.suggestion.is_some());
}

#[test]
fn test_dsqp_error_retryable() {
    assert!(DsqpError::new(DsqpErrorCode::Timeout, "").retryable());
    assert!(DsqpError::new(DsqpErrorCode::EngineError, "").retryable());
    assert!(!DsqpError::new(DsqpErrorCode::TableNotFound, "").retryable());
}

#[test]
fn test_dsqp_error_display() {
    let e = DsqpError::new(DsqpErrorCode::TableNotFound, "t not found");
    let s = format!("{}", e);
    assert!(s.contains("TABLE_NOT_FOUND"));
    assert!(s.contains("t not found"));
}

#[test]
fn test_dsqp_error_debug() {
    let e = DsqpError::new(DsqpErrorCode::InternalError, "x");
    let s = format!("{:?}", e);
    assert!(!s.is_empty());
}

#[test]
fn test_dsqp_error_clone() {
    let e = DsqpError::new(DsqpErrorCode::DuplicateKey, "dup");
    let e2 = e.clone();
    assert_eq!(e.code, e2.code);
}

#[test]
fn test_error_code_variants() {
    let codes = [
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::FieldNotFound,
        DsqpErrorCode::OperationNotSupported,
        DsqpErrorCode::InvalidFilter,
        DsqpErrorCode::InvalidType,
        DsqpErrorCode::MissingRequired,
        DsqpErrorCode::DuplicateKey,
        DsqpErrorCode::NotFound,
        DsqpErrorCode::InvalidRequest,
        DsqpErrorCode::CapacityExceeded,
        DsqpErrorCode::ForeignKeyViolation,
        DsqpErrorCode::NotNullViolation,
        DsqpErrorCode::TransactionNotFound,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
        DsqpErrorCode::ActionNotAllowed,
        DsqpErrorCode::InternalError,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
    ];
    for c in codes {
        let e = DsqpError::new(c.clone(), "test");
        assert!(!e.message.is_empty());
    }
}

#[test]
fn test_error_code_eq() {
    assert_eq!(DsqpErrorCode::TableNotFound, DsqpErrorCode::TableNotFound);
    assert_ne!(DsqpErrorCode::TableNotFound, DsqpErrorCode::InternalError);
}

#[test]
fn test_pks_error_table_not_found() {
    assert!(
        PksError::TableNotFound("u".into())
            .to_string()
            .contains("u")
    );
}

#[test]
fn test_pks_error_invalid_operation() {
    assert!(
        PksError::InvalidOperation("bad".into())
            .to_string()
            .contains("bad")
    );
}

#[test]
fn test_pks_error_field_not_found() {
    assert!(
        PksError::FieldNotFound("e".into())
            .to_string()
            .contains("e")
    );
}

#[test]
fn test_pks_error_invalid_filter() {
    assert!(
        PksError::InvalidFilter("f".into())
            .to_string()
            .contains("f")
    );
}

#[test]
fn test_pks_error_validation() {
    assert!(
        PksError::ValidationError("v".into())
            .to_string()
            .contains("v")
    );
}

#[test]
fn test_pks_error_storage() {
    assert!(PksError::StorageError("s".into()).to_string().contains("s"));
}

#[test]
fn test_pks_error_database() {
    assert!(
        PksError::DatabaseError("d".into())
            .to_string()
            .contains("d")
    );
}

#[test]
fn test_pks_error_transaction() {
    assert!(
        PksError::TransactionError("t".into())
            .to_string()
            .contains("t")
    );
}

#[test]
fn test_pks_error_io() {
    assert!(PksError::IoError("io".into()).to_string().contains("io"));
}

#[test]
fn test_pks_error_json() {
    assert!(PksError::JsonError("j".into()).to_string().contains("j"));
}

#[test]
fn test_pks_error_capacity() {
    assert!(
        PksError::CapacityExceeded("c".into())
            .to_string()
            .contains("c")
    );
}

#[test]
fn test_pks_error_permission() {
    assert!(
        PksError::PermissionDenied("p".into())
            .to_string()
            .contains("p")
    );
}

#[test]
fn test_pks_error_internal() {
    assert!(PksError::Internal("i".into()).to_string().contains("i"));
}

#[test]
fn test_pks_error_crypto() {
    assert!(
        PksError::CryptoError("cr".into())
            .to_string()
            .contains("cr")
    );
}

#[test]
fn test_pks_error_type_mismatch() {
    let e = PksError::TypeMismatch {
        field: "age".into(),
        expected: "i64".into(),
        actual: "str".into(),
    };
    let s = e.to_string();
    assert!(s.contains("age") && s.contains("i64") && s.contains("str"));
}

#[test]
fn test_pks_error_table_def() {
    assert!(
        PksError::TableDefinitionError("td".into())
            .to_string()
            .contains("td")
    );
}

#[test]
fn test_pks_error_from_io() {
    let io = std::io::Error::new(std::io::ErrorKind::NotFound, "f");
    let e: PksError = io.into();
    // 铁律 19：#[from] 转换到 Io 变体（保留 source 链），而非手动 IoError(String)
    assert!(matches!(e, PksError::Io(_)));
}

#[test]
fn test_pks_error_from_serde() {
    let je = serde_json::from_str::<serde_json::Value>("x").unwrap_err();
    let e: PksError = je.into();
    // 铁律 19：#[from] 转换到 Json 变体（保留 source 链），而非手动 JsonError(String)
    assert!(matches!(e, PksError::Json(_)));
}

#[test]
fn test_pks_error_debug() {
    let e = PksError::Internal("d".into());
    assert!(!format!("{:?}", e).is_empty());
}

#[test]
fn test_suggestion_display() {
    let s = DsqpSuggestion {
        message: "do this".into(),
        corrected_query: None,
    };
    assert_eq!(s.message, "do this");
    assert!(s.corrected_query.is_none());
}
