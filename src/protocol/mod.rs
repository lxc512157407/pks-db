pub mod audit_log;
/// DSQP protocol v0.5 -- Dynamic Static Query Protocol
mod audit_log_helpers;
pub mod event;
pub mod filter;
pub mod operation;
mod operation_helpers;
pub mod request;
pub mod response;
pub mod response_batch;
pub mod response_builders;
pub mod response_error;
pub mod response_error_code;
pub mod response_warning;
pub mod types;
pub mod validate;

// Re-export all public types so external `use crate::protocol::X` still works
pub use event::{ChangeEvent, ChangeEventType};
pub use filter::{parse_filter, parse_update_operation, FilterOp};
pub use operation::DsqpOperation;
pub use request::DsqpRequest;
pub use response::DsqpResponse;
pub use response_batch::{DsqpBatchTransaction, DsqpInteractiveTransaction};
pub use response_error::{DsqpError, DsqpSuggestion};
pub use response_error_code::DsqpErrorCode;
pub use response_warning::DsqpWarning;
pub use types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
pub use validate::{validate_request, validate_request_default, ABSOLUTE_MAX_LIMIT};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_parse_eq() {
        let op = parse_filter("name", &serde_json::json!("Alice"));
        assert!(matches!(op, FilterOp::Eq(_)));
    }

    #[test]
    fn test_parse_gt() {
        let op = parse_filter("age", &serde_json::json!({"$gt": 25}));
        assert!(matches!(op, FilterOp::Gt(25.0)));
    }

    #[test]
    fn test_parse_not_like() {
        let op = parse_filter("name", &serde_json::json!({"$not_like": "%spam%"}));
        assert!(matches!(op, FilterOp::NotLike(_)));
    }

    #[test]
    fn test_parse_is_null() {
        let op = parse_filter("email", &serde_json::json!({"$is_null": true}));
        assert!(matches!(op, FilterOp::IsNull(true)));
    }

    #[test]
    fn test_parse_nin() {
        let op = parse_filter(
            "status",
            &serde_json::json!({"$nin": ["deleted", "banned"]}),
        );
        assert!(matches!(op, FilterOp::Nin(_)));
    }

    #[test]
    fn test_parse_exists() {
        let op = parse_filter("nickname", &serde_json::json!({"$exists": true}));
        assert!(matches!(op, FilterOp::Exists(true)));
    }

    #[test]
    fn test_parse_regex() {
        let op = parse_filter("email", &serde_json::json!({"$regex": "^[a-z]+"}));
        assert!(matches!(op, FilterOp::Regex(_)));
    }

    #[test]
    fn test_parse_and() {
        let op = parse_filter(
            "$and",
            &serde_json::json!([{"age": {"$gt": 18}},{"status": "active"}]),
        );
        assert!(matches!(op, FilterOp::And(_)));
    }

    #[test]
    fn test_aggregate_spec_deserialize() {
        let json = r#"{"aggregates":[{"function":"count","alias":"total"},{"function":"avg","field":"age","alias":"avg_age"}],"group_by":["department"]}"#;
        let spec: AggregateSpec = serde_json::from_str(json).unwrap();
        assert_eq!(spec.aggregates.len(), 2);
        assert_eq!(spec.group_by, vec!["department"]);
    }

    #[test]
    fn test_dsqp_error_response() {
        let err = DsqpError::new(DsqpErrorCode::TableNotFound, "table not found");
        let resp = DsqpResponse::err("select", "users", err);
        assert!(resp.error.is_some());
        assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
    }

    #[test]
    fn test_request_with_distinct() {
        let json = r#"{"operation":"select","table":"users","fields":{"users":["department"]},"distinct":true}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert!(req.distinct);
    }

    #[test]
    fn test_update_operation_parse() {
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$set": "v"})),
            Some(UpdateOperation::Set(_))
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$unset": true})),
            Some(UpdateOperation::Unset)
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$inc": 1})),
            Some(UpdateOperation::Inc)
        ));
        assert!(matches!(
            parse_update_operation(&serde_json::json!({"$add": 5.0})),
            Some(UpdateOperation::Add(5.0))
        ));
        assert!(parse_update_operation(&serde_json::json!("plain")).is_none());
    }

    #[test]
    fn test_change_event() {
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

    #[test]
    fn test_since_field() {
        let json = r#"{"operation":"subscribe","table":"users","since":100}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.since, Some(100));
    }

    #[test]
    fn test_ttl_field() {
        let json = r#"{"operation":"insert","table":"sessions","data":{"token":"abc"},"ttl":3600}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.ttl, Some(3600));
    }

    #[test]
    fn test_default_ttl_none() {
        assert!(DsqpRequest::default().ttl.is_none());
    }

    #[test]
    fn test_default_since_none() {
        assert!(DsqpRequest::default().since.is_none());
    }
}
