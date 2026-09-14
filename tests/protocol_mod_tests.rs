//! Plan 7：protocol 模块（mod.rs）集成测试
//!
//! 从 src/protocol/mod.rs 迁移而来（原文件测试占比 427%，违反铁律 16）。
//! 通过 public API（protocol 模块 re-export）验证 filter 解析、聚合反序列化、
//! 错误响应构造、订阅 TTL/since 字段解析等行为。

use pks_db::protocol::{
    AggregateSpec, ChangeEvent, ChangeEventType, DsqpError, DsqpErrorCode, DsqpRequest,
    DsqpResponse, FilterOp, UpdateOperation, parse_filter, parse_update_operation,
};
use std::collections::HashMap;

/// eq 操作符解析为 FilterOp::Eq
#[test]
fn protocol_parse_eq() {
    let op = parse_filter("name", &serde_json::json!("Alice"));
    assert!(matches!(op, FilterOp::Eq(_)));
}

/// $gt 操作符解析为 FilterOp::Gt(25.0)
#[test]
fn protocol_parse_gt() {
    let op = parse_filter("age", &serde_json::json!({"$gt": 25}));
    assert!(matches!(op, FilterOp::Gt(25.0)));
}

/// $not_like 操作符解析为 FilterOp::NotLike
#[test]
fn protocol_parse_not_like() {
    let op = parse_filter("name", &serde_json::json!({"$not_like": "%spam%"}));
    assert!(matches!(op, FilterOp::NotLike(_)));
}

/// $is_null 解析为 FilterOp::IsNull(true)
#[test]
fn protocol_parse_is_null() {
    let op = parse_filter("email", &serde_json::json!({"$is_null": true}));
    assert!(matches!(op, FilterOp::IsNull(true)));
}

/// $nin 解析为 FilterOp::Nin
#[test]
fn protocol_parse_nin() {
    let op = parse_filter(
        "status",
        &serde_json::json!({"$nin": ["deleted", "banned"]}),
    );
    assert!(matches!(op, FilterOp::Nin(_)));
}

/// $exists 解析为 FilterOp::Exists(true)
#[test]
fn protocol_parse_exists() {
    let op = parse_filter("nickname", &serde_json::json!({"$exists": true}));
    assert!(matches!(op, FilterOp::Exists(true)));
}

/// $regex 解析为 FilterOp::Regex
#[test]
fn protocol_parse_regex() {
    let op = parse_filter("email", &serde_json::json!({"$regex": "^[a-z]+"}));
    assert!(matches!(op, FilterOp::Regex(_)));
}

/// $and 复合条件解析为 FilterOp::And
#[test]
fn protocol_parse_and() {
    let op = parse_filter(
        "$and",
        &serde_json::json!([{"age": {"$gt": 18}},{"status": "active"}]),
    );
    assert!(matches!(op, FilterOp::And(_)));
}

/// AggregateSpec 反序列化：aggregates 列表 + group_by 字段
#[test]
fn protocol_aggregate_spec_deserialize() {
    let json = r#"{"aggregates":[{"function":"count","alias":"total"},{"function":"avg","field":"age","alias":"avg_age"}],"group_by":["department"]}"#;
    let spec: AggregateSpec = serde_json::from_str(json).unwrap();
    assert_eq!(spec.aggregates.len(), 2);
    assert_eq!(spec.group_by, vec!["department"]);
}

/// DsqpResponse::err 构造的错误响应：error 和 error_code 正确
#[test]
fn protocol_dsqp_error_response() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "table not found");
    let resp = DsqpResponse::err("select", "users", err);
    assert!(resp.error.is_some());
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
}

/// DsqpRequest distinct 字段反序列化
#[test]
fn protocol_request_with_distinct() {
    let json = r#"{"operation":"select","table":"users","fields":{"users":["department"]},"distinct":true}"#;
    let req: DsqpRequest = serde_json::from_str(json).unwrap();
    assert!(req.distinct);
}

/// parse_update_operation 覆盖 $set/$unset/$inc/$add 4 种合法路径 + 1 种非法路径
#[test]
fn protocol_update_operation_parse() {
    assert!(matches!(
        parse_update_operation(&serde_json::json!({"$set": "v"})),
        Some(UpdateOperation::Set(_))
    ));
    assert!(matches!(
        parse_update_operation(&serde_json::json!({"$unset": true})),
        Some(UpdateOperation::Unset)
    ));
    // $inc 语义修复（MongoDB 化）：带数值参数 → Add(n)；无参/null 才是 Inc(+1)
    assert!(matches!(
        parse_update_operation(&serde_json::json!({"$inc": 1})),
        Some(UpdateOperation::Add(n)) if n == 1.0
    ));
    assert!(matches!(
        parse_update_operation(&serde_json::json!({"$add": 5.0})),
        Some(UpdateOperation::Add(5.0))
    ));
    assert!(parse_update_operation(&serde_json::json!("plain")).is_none());
}

/// ChangeEvent.to_value 输出包含 event_type 和 id
#[test]
fn protocol_change_event() {
    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "users".into(),
        id: 42,
        data: HashMap::new(),
        timestamp: 100,
    };
    let val = event.to_value();
    assert_eq!(val["event_type"], "update");
    assert_eq!(val["id"], 42);
}

/// subscribe 请求 since 字段反序列化
#[test]
fn protocol_since_field() {
    let json = r#"{"operation":"subscribe","table":"users","since":100}"#;
    let req: DsqpRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.since, Some(100));
}

/// insert 请求 ttl 字段反序列化
#[test]
fn protocol_ttl_field() {
    let json = r#"{"operation":"insert","table":"sessions","data":{"token":"abc"},"ttl":3600}"#;
    let req: DsqpRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.ttl, Some(3600));
}

/// 默认 DsqpRequest 的 ttl 为 None
#[test]
fn protocol_default_ttl_none() {
    assert!(DsqpRequest::default().ttl.is_none());
}

/// 默认 DsqpRequest 的 since 为 None
#[test]
fn protocol_default_since_none() {
    assert!(DsqpRequest::default().since.is_none());
}
