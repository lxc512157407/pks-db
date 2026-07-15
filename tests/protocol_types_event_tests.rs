//! protocol 核心类型集成测试（types / event / response_warning / response_error）
//! 目标：types.rs (0%) / event.rs (0%) / response_warning.rs (0%) / response_error.rs (0%)

use pks_db::protocol::event::{ChangeEvent, ChangeEventType};
use pks_db::protocol::response_error::{DsqpError, DsqpSuggestion};
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::response_warning::DsqpWarning;
use pks_db::protocol::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
use serde_json::json;
use std::collections::HashMap;

// ---------------- types.rs ----------------

#[test]
fn pagination_roundtrip_and_offset_default() {
    let p = Pagination {
        limit: 10,
        offset: 5,
    };
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["limit"], 10);
    assert_eq!(v["offset"], 5);
    // offset 有 #[serde(default)]：缺省时为 0
    let only_limit: Pagination = serde_json::from_str(r#"{"limit":7}"#).unwrap();
    assert_eq!(only_limit.limit, 7);
    assert_eq!(only_limit.offset, 0);
}

#[test]
fn orderby_direction_default_is_asc() {
    // 覆盖 default_asc()：缺省 direction → Asc
    let ob: OrderBy = serde_json::from_str(r#"{"field":"ts"}"#).unwrap();
    assert_eq!(ob.field, "ts");
    assert_eq!(ob.direction, SortDirection::Asc);

    // 显式 desc
    let ob2: OrderBy = serde_json::from_str(r#"{"field":"id","direction":"desc"}"#).unwrap();
    assert_eq!(ob2.direction, SortDirection::Desc);
}

#[test]
fn update_operation_variants_serde() {
    // 覆盖各变体构造 + serde（rename_all lowercase）
    // 单元变体（Unset/Inc/Dec）序列化为字符串；newtype 变体序列化为 {tag: inner}
    let newtype_cases: Vec<(UpdateOperation, &str)> = vec![
        (UpdateOperation::Set(json!(42)), "set"),
        (UpdateOperation::Add(1.5), "add"),
        (UpdateOperation::Sub(0.5), "sub"),
        (UpdateOperation::Mul(2.0), "mul"),
        (UpdateOperation::Div(3.0), "div"),
    ];
    for (op, tag) in &newtype_cases {
        let v = serde_json::to_value(op).unwrap();
        assert!(v.get(*tag).is_some(), "newtype 变体 {tag} 应序列化为对象键");
        // round-trip
        let back: UpdateOperation =
            serde_json::from_str(&serde_json::to_string(op).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            v,
            "{tag} 变体往返后序列化应一致"
        );
    }
    let unit_cases: Vec<(UpdateOperation, &str)> = vec![
        (UpdateOperation::Unset, "unset"),
        (UpdateOperation::Inc, "inc"),
        (UpdateOperation::Dec, "dec"),
    ];
    for (op, tag) in &unit_cases {
        let v = serde_json::to_value(op).unwrap();
        assert_eq!(v.as_str(), Some(*tag), "单元变体 {tag} 应序列化为字符串");
        let back: UpdateOperation =
            serde_json::from_str(&serde_json::to_string(op).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            v,
            "{tag} 变体往返后序列化应一致"
        );
    }
}

#[test]
fn aggregate_types_construct() {
    let f = AggregateField {
        function: AggregateFunction::CountDistinct,
        field: Some("uid".into()),
        alias: Some("c".into()),
    };
    assert_eq!(f.function, AggregateFunction::CountDistinct);
    // AggregateFunction serde rename
    let v = serde_json::to_value(AggregateFunction::CountDistinct).unwrap();
    assert_eq!(v, "count_distinct");

    let mut having = HashMap::new();
    having.insert("cnt".into(), json!(1));
    let spec = AggregateSpec {
        aggregates: vec![f],
        group_by: vec!["grp".into()],
        having,
    };
    assert_eq!(spec.aggregates.len(), 1);
    assert_eq!(spec.group_by, vec!["grp"]);
}

// ---------------- event.rs ----------------

#[test]
fn change_event_to_value_insert_update_delete() {
    // 覆盖 to_value() 三个 match 分支
    let mut data = HashMap::new();
    data.insert("k".into(), json!(1));

    for (etype, expect) in [
        (ChangeEventType::Insert, "insert"),
        (ChangeEventType::Update, "update"),
        (ChangeEventType::Delete, "delete"),
    ] {
        let ev = ChangeEvent {
            event_type: etype,
            table: "t".into(),
            id: 9,
            data: data.clone(),
            timestamp: 123,
        };
        let v = ev.to_value();
        assert_eq!(v["event_type"], expect);
        assert_eq!(v["table"], "t");
        assert_eq!(v["id"], 9);
        assert_eq!(v["timestamp"], 123);
    }
}

// ---------------- response_warning.rs ----------------

#[test]
fn warning_ambiguous_field() {
    let w = DsqpWarning::ambiguous_field("name", &["users", "admins"]);
    assert_eq!(w.code, "AMBIGUOUS_FIELD");
    assert!(w.message.contains("name"));
    let fields = w.fields.unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields[0].contains("users.name"));
    assert!(fields[1].contains("admins.name"));
}

#[test]
fn warning_result_truncated() {
    let w = DsqpWarning::result_truncated(100);
    assert_eq!(w.code, "RESULT_TRUNCATED");
    assert!(w.message.contains("100"));
    assert!(w.fields.is_none());
    // fields 为 None 时序列化应被跳过（skip_serializing_if）
    let v = serde_json::to_value(&w).unwrap();
    assert!(v.get("fields").is_none());
}

// ---------------- response_error.rs ----------------

#[test]
fn error_new_basic() {
    let e = DsqpError::new(DsqpErrorCode::TableNotFound, "no such table");
    assert_eq!(e.message, "no such table");
    assert!(e.detail.is_none());
    assert!(e.suggestion.is_none());
    assert!(!e.retryable()); // TableNotFound 不可重试
}

#[test]
fn error_with_detail() {
    let e = DsqpError::with_detail(
        DsqpErrorCode::InvalidRequest,
        "bad",
        json!({"hint": "check filter"}),
    );
    assert_eq!(e.detail.as_ref().unwrap()["hint"], "check filter");
    assert!(e.suggestion.is_none());
    assert!(!e.retryable());
}

#[test]
fn error_with_suggestion() {
    let sug = DsqpSuggestion {
        message: "try again".into(),
        corrected_query: Some(json!({"op": "scan"})),
    };
    let e = DsqpError::with_suggestion(DsqpErrorCode::ConfirmRequired, "need confirm", sug);
    let s = e.suggestion.as_ref().unwrap();
    assert_eq!(s.message, "try again");
    assert!(s.corrected_query.is_some());
    // ConfirmRequired 可重试
    assert!(e.retryable());
    // corrected_query 为 Some 时不被 skip
    let v = serde_json::to_value(&e).unwrap();
    assert!(v["suggestion"]["corrected_query"].is_object());
}

#[test]
fn error_retryable_true_and_false_branches() {
    // 可重试分支
    for code in [
        DsqpErrorCode::Timeout,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::EngineError,
    ] {
        let e = DsqpError::new(code.clone(), "x");
        assert!(e.retryable(), "{:?} 应可重试", code);
    }
    // 不可重试分支
    for code in [
        DsqpErrorCode::FieldNotFound,
        DsqpErrorCode::InvalidType,
        DsqpErrorCode::NotNullViolation,
    ] {
        let e = DsqpError::new(code.clone(), "x");
        assert!(!e.retryable(), "{:?} 不应可重试", code);
    }
}

#[test]
fn error_display_format() {
    let e = DsqpError::new(DsqpErrorCode::TableNotFound, "missing");
    let s = format!("{}", e);
    assert!(s.contains("TABLE_NOT_FOUND"));
    assert!(s.contains("missing"));
}
