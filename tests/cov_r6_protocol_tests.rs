/// 第6轮：Protocol 协议层测试
use pks_db::protocol::{
    DsqpError, DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse, DsqpSuggestion, FilterOp,
    UpdateOperation, parse_filter, parse_update_operation,
};
use serde_json::json;

#[test]
fn test_filter_eq_string() {
    assert!(matches!(
        parse_filter("name", &json!("Alice")),
        FilterOp::Eq(_)
    ));
}

#[test]
fn test_filter_eq_number() {
    assert!(matches!(parse_filter("age", &json!(25)), FilterOp::Eq(_)));
}

#[test]
fn test_filter_gt() {
    assert!(matches!(
        parse_filter("age", &json!({"$gt": 18})),
        FilterOp::Gt(_)
    ));
}

#[test]
fn test_filter_gte() {
    assert!(matches!(
        parse_filter("age", &json!({"$gte": 18})),
        FilterOp::Gte(_)
    ));
}

#[test]
fn test_filter_lt() {
    assert!(matches!(
        parse_filter("age", &json!({"$lt": 60})),
        FilterOp::Lt(_)
    ));
}

#[test]
fn test_filter_lte() {
    assert!(matches!(
        parse_filter("age", &json!({"$lte": 60})),
        FilterOp::Lte(_)
    ));
}

#[test]
fn test_filter_ne() {
    assert!(matches!(
        parse_filter("status", &json!({"$ne": "del"})),
        FilterOp::Ne(_)
    ));
}

#[test]
fn test_filter_in() {
    assert!(matches!(
        parse_filter("role", &json!({"$in": ["a", "b"]})),
        FilterOp::In(_)
    ));
}

#[test]
fn test_filter_nin() {
    assert!(matches!(
        parse_filter("role", &json!({"$nin": ["b"]})),
        FilterOp::Nin(_)
    ));
}

#[test]
fn test_filter_like() {
    assert!(matches!(
        parse_filter("name", &json!({"$like": "%test%"})),
        FilterOp::Like(_)
    ));
}

#[test]
fn test_filter_not_like() {
    assert!(matches!(
        parse_filter("name", &json!({"$not_like": "%spam%"})),
        FilterOp::NotLike(_)
    ));
}

#[test]
fn test_filter_regex() {
    assert!(matches!(
        parse_filter("email", &json!({"$regex": "^[a-z]+"})),
        FilterOp::Regex(_)
    ));
}

#[test]
fn test_filter_exists() {
    assert!(matches!(
        parse_filter("f", &json!({"$exists": true})),
        FilterOp::Exists(true)
    ));
}

#[test]
fn test_filter_is_null() {
    assert!(matches!(
        parse_filter("f", &json!({"$is_null": true})),
        FilterOp::IsNull(true)
    ));
}

#[test]
fn test_filter_and() {
    assert!(matches!(
        parse_filter("$and", &json!([{"age": {"$gt": 18}}, {"s": "a"}])),
        FilterOp::And(_)
    ));
}

#[test]
fn test_filter_or() {
    assert!(matches!(
        parse_filter("$or", &json!([{"r": "admin"}, {"l": {"$gte": 5}}])),
        FilterOp::Or(_)
    ));
}

#[test]
fn test_update_set() {
    assert!(matches!(
        parse_update_operation(&json!({"$set": "v"})),
        Some(UpdateOperation::Set(_))
    ));
}

#[test]
fn test_update_unset() {
    assert!(matches!(
        parse_update_operation(&json!({"$unset": true})),
        Some(UpdateOperation::Unset)
    ));
}

#[test]
fn test_update_inc() {
    // 4d25c563 语义修复：$inc 尊重参数值（MongoDB 语义）——
    // 带数值 → Add(n)；无参/null → Inc（向后兼容旧语义）
    assert!(matches!(
        parse_update_operation(&json!({"$inc": 1})),
        Some(UpdateOperation::Add(n)) if n == 1.0
    ));
    assert!(matches!(
        parse_update_operation(&json!({"$inc": null})),
        Some(UpdateOperation::Inc)
    ));
}

#[test]
fn test_update_add() {
    assert!(matches!(
        parse_update_operation(&json!({"$add": 5.0})),
        Some(UpdateOperation::Add(_))
    ));
}

#[test]
fn test_update_mul() {
    assert!(matches!(
        parse_update_operation(&json!({"$mul": 2.0})),
        Some(UpdateOperation::Mul(_))
    ));
}

#[test]
fn test_update_plain() {
    assert!(parse_update_operation(&json!("plain")).is_none());
}

#[test]
fn test_response_ok() {
    let resp = DsqpResponse::ok("insert", "users", vec![], Some(0));
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "insert");
    assert_eq!(resp.table, "users");
}

#[test]
fn test_response_err() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "not found");
    let resp = DsqpResponse::err("select", "users", err);
    assert!(resp.error.is_some());
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
}

#[test]
fn test_response_default() {
    let resp = DsqpResponse::default();
    assert!(resp.data.is_empty());
}

#[test]
fn test_request_deserialize() {
    let json_str = r#"{"operation":"select","table":"users","fields":{"users":["name"]}}"#;
    let req: DsqpRequest = serde_json::from_str(json_str).unwrap();
    assert_eq!(req.operation, DsqpOperation::Select);
    assert_eq!(req.table, "users");
}

#[test]
fn test_request_with_ttl() {
    let json_str = r#"{"operation":"insert","table":"s","data":{},"ttl":3600}"#;
    let req: DsqpRequest = serde_json::from_str(json_str).unwrap();
    assert_eq!(req.ttl, Some(3600));
}

#[test]
fn test_request_with_distinct() {
    let json_str = r#"{"operation":"select","table":"u","fields":{"u":["d"]},"distinct":true}"#;
    let req: DsqpRequest = serde_json::from_str(json_str).unwrap();
    assert!(req.distinct);
}

#[test]
fn test_request_defaults() {
    let req = DsqpRequest::default();
    assert!(req.ttl.is_none());
    assert!(req.since.is_none());
    assert!(!req.distinct);
}

#[test]
fn test_dsqp_suggestion() {
    let sugg = DsqpSuggestion {
        message: "fix it".to_string(),
        corrected_query: Some(json!({"op": "select"})),
    };
    assert_eq!(sugg.message, "fix it");
    assert!(sugg.corrected_query.is_some());
}

#[test]
fn test_error_with_suggestion() {
    let sugg = DsqpSuggestion {
        message: "try again".to_string(),
        corrected_query: None,
    };
    let err = DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "bad", sugg);
    assert!(err.suggestion.is_some());
}

#[test]
fn test_error_with_detail() {
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidFilter,
        "bad filter",
        json!({"field": "age"}),
    );
    assert!(err.detail.is_some());
}

#[test]
fn test_error_retryable() {
    let err = DsqpError::new(DsqpErrorCode::Timeout, "timeout");
    assert!(err.retryable());
}

#[test]
fn test_error_display() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "missing");
    let s = format!("{}", err);
    assert!(s.contains("TABLE_NOT_FOUND"));
    assert!(s.contains("missing"));
}
