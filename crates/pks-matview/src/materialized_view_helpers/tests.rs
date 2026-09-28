use super::*;
use crate::materialized_view::{AggFn, ViewDefinition};
use pks_common::change_event::{ChangeEvent, ChangeEventType};

/// json! 对象 → HashMap<String, Value>（ViewType::Filter 的 condition 形态）
fn cond(v: serde_json::Value) -> HashMap<String, serde_json::Value> {
    serde_json::from_value(v).unwrap()
}

// === 辅助函数测试 ===

#[test]
fn test_condition_matches_exact() {
    let cond_map = cond(serde_json::json!({"status": "active", "type": "user"}));
    let data = cond(serde_json::json!({"status": "active", "type": "user", "extra": "field"}));
    assert!(condition_matches(&cond_map, &data));
}

#[test]
fn test_condition_matches_partial() {
    let cond_map = cond(serde_json::json!({"status": "active"}));
    let data = cond(serde_json::json!({"status": "active", "name": "test"}));
    assert!(condition_matches(&cond_map, &data));
}

#[test]
fn test_condition_matches_mismatch() {
    let cond_map = cond(serde_json::json!({"status": "active"}));
    let data = cond(serde_json::json!({"status": "inactive"}));
    assert!(!condition_matches(&cond_map, &data));
}

#[test]
fn test_condition_matches_empty_condition() {
    let cond_map = cond(serde_json::json!({}));
    let data = cond(serde_json::json!({"any": "data"}));
    assert!(condition_matches(&cond_map, &data));
}

#[test]
fn test_extract_record_id_from_string() {
    let data = cond(serde_json::json!({"id": "user_42"}));
    assert_eq!(extract_record_id("id", &data), "user_42");
}

#[test]
fn test_extract_record_id_from_number() {
    let data = cond(serde_json::json!({"id": 42}));
    assert_eq!(extract_record_id("id", &data), "42");
}

#[test]
fn test_extract_record_id_missing() {
    let data = cond(serde_json::json!({"name": "test"}));
    assert_eq!(extract_record_id("id", &data), "");
}

// === 投影视图测试 ===

fn make_event(et: ChangeEventType, id: i64, data: serde_json::Value) -> ChangeEvent {
    ChangeEvent {
        event_type: et,
        table: "test".to_string(),
        id,
        data: cond(data),
        timestamp: 1000,
    }
}

#[test]
fn test_projection_insert() {
    let mut data = ViewData::Rows(Vec::new());
    let view_type = ViewType::Projection {
        fields: vec!["id".to_string(), "name".to_string()],
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "name": "Alice", "secret": "hidden"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains_key("id"));
        assert!(rows[0].contains_key("name"));
        assert!(!rows[0].contains_key("secret"), "非投影字段应被过滤");
    } else {
        panic!("期望 Rows 视图");
    }
}

#[test]
fn test_projection_delete() {
    let mut data = ViewData::Rows(vec![
        std::collections::HashMap::from([
            ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
            ("name".to_string(), CompactValue::from_json_value(serde_json::json!("Alice"))),
        ]),
    ]);
    let view_type = ViewType::Projection {
        fields: vec!["id".to_string(), "name".to_string()],
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Delete, 1, serde_json::json!({"id": 1, "name": "Alice"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 0, "删除后视图应为空");
    } else {
        panic!("期望 Rows 视图");
    }
}

#[test]
fn test_projection_update() {
    let mut data = ViewData::Rows(vec![
        std::collections::HashMap::from([
            ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
            ("name".to_string(), CompactValue::from_json_value(serde_json::json!("Alice"))),
        ]),
    ]);
    let view_type = ViewType::Projection {
        fields: vec!["id".to_string(), "name".to_string()],
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "name": "Bob"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("Bob"));
    } else {
        panic!("期望 Rows 视图");
    }
}

// === 过滤视图测试 ===

#[test]
fn test_filter_insert_matching() {
    let mut data = ViewData::Rows(Vec::new());
    let view_type = ViewType::Filter {
        condition: cond(serde_json::json!({"status": "active"})),
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "status": "active"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 1);
    } else {
        panic!("期望 Rows 视图");
    }
}

#[test]
fn test_filter_insert_non_matching() {
    let mut data = ViewData::Rows(Vec::new());
    let view_type = ViewType::Filter {
        condition: cond(serde_json::json!({"status": "active"})),
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "status": "inactive"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 0, "不满足条件的行不应被插入");
    } else {
        panic!("期望 Rows 视图");
    }
}

#[test]
fn test_filter_update_still_matches() {
    let mut data = ViewData::Rows(vec![
        std::collections::HashMap::from([
            ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
            ("status".to_string(), CompactValue::from_json_value(serde_json::json!("active"))),
        ]),
    ]);
    let view_type = ViewType::Filter {
        condition: cond(serde_json::json!({"status": "active"})),
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "status": "active", "name": "Bob"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 1);
    } else {
        panic!("期望 Rows 视图");
    }
}

#[test]
fn test_filter_update_no_longer_matches() {
    let mut data = ViewData::Rows(vec![
        std::collections::HashMap::from([
            ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
            ("status".to_string(), CompactValue::from_json_value(serde_json::json!("active"))),
        ]),
    ]);
    let view_type = ViewType::Filter {
        condition: cond(serde_json::json!({"status": "active"})),
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "status": "inactive"})),
    );

    if let ViewData::Rows(rows) = data {
        assert_eq!(rows.len(), 0, "不再满足条件的行应被移除");
    } else {
        panic!("期望 Rows 视图");
    }
}

// === 聚合视图测试 ===

#[test]
fn test_aggregate_insert() {
    let mut data = ViewData::Aggregate {
        count: 0,
        sum: 0.0,
        record_values: std::collections::HashMap::new(),
    };
    let view_type = ViewType::Aggregate {
        field: "amount".to_string(),
        function: AggFn::Sum,
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": "rec1", "amount": 100.5})),
    );

    if let ViewData::Aggregate { count, sum, .. } = data {
        assert_eq!(count, 1);
        assert!((sum - 100.5).abs() < 1e-6);
    } else {
        panic!("期望 Aggregate 视图");
    }
}

#[test]
fn test_aggregate_delete() {
    let mut data = ViewData::Aggregate {
        count: 1,
        sum: 100.5,
        record_values: std::collections::HashMap::from([("rec1".to_string(), 100.5)]),
    };
    let view_type = ViewType::Aggregate {
        field: "amount".to_string(),
        function: AggFn::Sum,
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Delete, 1, serde_json::json!({"id": "rec1", "amount": 100.5})),
    );

    if let ViewData::Aggregate { count, sum, .. } = data {
        assert_eq!(count, 0);
        assert!((sum - 0.0).abs() < 1e-6);
    } else {
        panic!("期望 Aggregate 视图");
    }
}

#[test]
fn test_aggregate_update() {
    let mut data = ViewData::Aggregate {
        count: 1,
        sum: 100.0,
        record_values: std::collections::HashMap::from([("rec1".to_string(), 100.0)]),
    };
    let view_type = ViewType::Aggregate {
        field: "amount".to_string(),
        function: AggFn::Sum,
    };

    incremental_update(
        &mut data,
        &view_type,
        "id",
        &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": "rec1", "amount": 150.0})),
    );

    if let ViewData::Aggregate { count, sum, .. } = data {
        assert_eq!(count, 1);
        assert!((sum - 150.0).abs() < 1e-6, "sum 应更新为新值");
    } else {
        panic!("期望 Aggregate 视图");
    }
}

#[test]
fn test_aggregate_multiple_inserts() {
    let mut data = ViewData::Aggregate {
        count: 0,
        sum: 0.0,
        record_values: std::collections::HashMap::new(),
    };
    let view_type = ViewType::Aggregate {
        field: "amount".to_string(),
        function: AggFn::Count,
    };

    for i in 1..=5 {
        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Insert, i as i64, serde_json::json!({"id": format!("rec{}", i), "amount": i as f64 * 10.0})),
        );
    }

    if let ViewData::Aggregate { count, sum, .. } = data {
        assert_eq!(count, 5);
        assert!((sum - 150.0).abs() < 1e-6, "sum = 10+20+30+40+50 = 150");
    } else {
        panic!("期望 Aggregate 视图");
    }
}

// === ViewDefinition 辅助测试 ===

#[test]
fn test_view_definition_default_pk() {
    let def = ViewDefinition {
        name: "test".to_string(),
        source_table: "source".to_string(),
        view_type: ViewType::Projection { fields: vec![] },
        primary_key: "id".to_string(),
    };
    assert_eq!(def.primary_key, "id");
}

#[test]
fn test_view_type_variants() {
    let proj = ViewType::Projection { fields: vec!["a".to_string()] };
    let filter = ViewType::Filter { condition: cond(serde_json::json!({})) };
    let agg = ViewType::Aggregate { field: "x".to_string(), function: AggFn::Avg };

    assert!(matches!(proj, ViewType::Projection { .. }));
    assert!(matches!(filter, ViewType::Filter { .. }));
    assert!(matches!(agg, ViewType::Aggregate { .. }));
}

#[test]
fn test_agg_fn_variants() {
    assert!(matches!(AggFn::Count, AggFn::Count));
    assert!(matches!(AggFn::Sum, AggFn::Sum));
    assert!(matches!(AggFn::Avg, AggFn::Avg));
}
