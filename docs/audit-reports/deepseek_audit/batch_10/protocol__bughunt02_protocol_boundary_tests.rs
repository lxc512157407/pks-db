use crate::error::PksError;
use crate::protocol::{
    ABSOLUTE_MAX_LIMIT, DsqpOperation, DsqpRequest, FilterOp, Pagination, parse_filter,
    parse_update_operation, validate_request, validate_request_default,
};
use serde_json::{Value, json};

fn base_select_request() -> DsqpRequest {
    DsqpRequest {
        table: "users".to_string(),
        ..DsqpRequest::default()
    }
}

fn assert_eq_null(op: FilterOp) {
    match op {
        FilterOp::Eq(v) => assert!(v.is_null(), "无效过滤器应降级为 Eq(Null)"),
        other => panic!("无效过滤器应降级为 Eq(Null)，实际为 {other:?}"),
    }
}

fn assert_capacity_error(result: crate::PksResult<()>) {
    match result {
        Err(PksError::CapacityExceeded(_)) => {}
        other => panic!("期望 CapacityExceeded，实际为 {other:?}"),
    }
}

fn assert_validation_error(result: crate::PksResult<()>) {
    match result {
        Err(PksError::ValidationError(_)) => {}
        other => panic!("期望 ValidationError，实际为 {other:?}"),
    }
}

#[test]
fn parse_numeric_operator_rejects_string_value() {
    assert_eq_null(parse_filter("age", &json!({"$gt": "18"})));
    assert_eq_null(parse_filter("age", &json!({"$gte": null})));
    assert_eq_null(parse_filter("age", &json!({"$lt": [1]})));
    assert_eq_null(parse_filter("age", &json!({"$lte": {"n": 1}})));
}

#[test]
fn parse_between_accepts_exactly_two_numeric_bounds() {
    match parse_filter("age", &json!({"$between": [18, 65]})) {
        FilterOp::Between(lo, hi) => {
            assert_eq!(lo, 18.0);
            assert_eq!(hi, 65.0);
        }
        other => panic!("两个数字边界应解析为 Between，实际为 {other:?}"),
    }
}

#[test]
fn parse_between_rejects_missing_or_non_numeric_bounds() {
    assert_eq_null(parse_filter("age", &json!({"$between": [18]})));
    assert_eq_null(parse_filter("age", &json!({"$between": [18, "65"]})));
    assert_eq_null(parse_filter("age", &json!({"$between": []})));
}

#[test]
fn parse_between_rejects_extra_bounds_instead_of_silently_ignoring_them() {
    assert_eq_null(parse_filter("age", &json!({"$between": [18, 65, 99]})));
}

#[test]
fn parse_logical_array_keeps_only_object_items_without_panicking() {
    match parse_filter(
        "$or",
        &json!([{"age": {"$gt": 18}}, null, 42, {"name": "a"}]),
    ) {
        FilterOp::Or(branches) => {
            assert_eq!(branches.len(), 2, "非对象逻辑分支应被忽略");
            assert_eq!(branches[0].len(), 1);
            assert_eq!(branches[1].len(), 1);
        }
        other => panic!("$or 数组应解析为 Or，实际为 {other:?}"),
    }
}

#[test]
fn parse_logical_object_compat_path_parses_inner_array() {
    match parse_filter(
        "$and",
        &json!({"$and": [{"age": {"$gte": 18}}, {"active": true}]}),
    ) {
        FilterOp::And(branches) => {
            assert_eq!(branches.len(), 2);
            assert_eq!(branches[0].len(), 1);
            assert_eq!(branches[1].len(), 1);
        }
        other => panic!("对象兼容格式 $and 应解析为 And，实际为 {other:?}"),
    }
}

#[test]
fn parse_total_condition_limit_degrades_excess_conditions() {
    let branches: Vec<Value> = (0..10_005)
        .map(|idx| json!({format!("f{idx}"): idx}))
        .collect();

    match parse_filter("$or", &Value::Array(branches)) {
        FilterOp::Or(parsed) => {
            assert_eq!(parsed.len(), 10_005);
            let last = parsed
                .last()
                .and_then(|branch| branch.first())
                .expect("应有最后条件");
            match &last.1 {
                FilterOp::Eq(v) => assert!(v.is_null(), "超出总条件上限的条件应降级为 Eq(Null)"),
                other => panic!("超出总条件上限的条件应降级为 Eq(Null)，实际为 {other:?}"),
            }
        }
        other => panic!("宽 $or 应解析为 Or，实际为 {other:?}"),
    }
}

#[test]
fn parse_update_operation_respects_priority_and_numeric_validation() {
    let op = parse_update_operation(&json!({"$set": 1, "$inc": true})).expect("$set 应优先");
    match op {
        crate::protocol::UpdateOperation::Set(v) => assert_eq!(v, json!(1)),
        other => panic!("应优先解析 $set，实际为 {other:?}"),
    }

    assert!(parse_update_operation(&json!({"$add": "1"})).is_none());
    assert!(parse_update_operation(&json!({"$unknown": 1})).is_none());
}

#[test]
fn validate_rejects_tableless_regular_operations() {
    let req = DsqpRequest::default();
    assert_validation_error(validate_request_default(&req));
}

#[test]
fn validate_allows_tableless_instance_level_operations() {
    for operation in [
        DsqpOperation::Metrics,
        DsqpOperation::Backup,
        DsqpOperation::Restore,
    ] {
        let req = DsqpRequest {
            operation,
            table: String::new(),
            ..DsqpRequest::default()
        };
        validate_request_default(&req).expect("实例级操作不应要求 table");
    }
}

#[test]
fn validate_aggregate_requires_spec() {
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "orders".to_string(),
        aggregate: None,
        ..DsqpRequest::default()
    };
    assert_validation_error(validate_request_default(&req));
}

#[test]
fn validate_pagination_limit_boundaries() {
    let mut req = base_select_request();
    req.pagination = Some(Pagination {
        limit: 0,
        offset: 0,
    });
    assert_capacity_error(validate_request_default(&req));

    req.pagination = Some(Pagination {
        limit: ABSOLUTE_MAX_LIMIT,
        offset: 0,
    });
    validate_request_default(&req).expect("绝对上限本身应允许");

    req.pagination = Some(Pagination {
        limit: ABSOLUTE_MAX_LIMIT + 1,
        offset: 0,
    });
    assert_capacity_error(validate_request(&req, u64::MAX));
}

#[test]
fn validate_pagination_offset_boundaries() {
    let mut req = base_select_request();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT,
    });
    validate_request_default(&req).expect("offset 绝对上限本身应允许");

    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT + 1,
    });
    assert_capacity_error(validate_request_default(&req));
}

#[test]
fn validate_regular_filter_rejects_too_deep_value() {
    let mut req = base_select_request();
    req.filters.insert(
        "profile".to_string(),
        json!({"a": {"b": {"c": {"d": {"e": 1}}}}}),
    );
    assert_validation_error(validate_request_default(&req));
}

#[test]
fn validate_skips_operator_and_internal_filter_depth_checks() {
    let mut req = base_select_request();
    req.filters.insert(
        "$or".to_string(),
        json!({"a": {"b": {"c": {"d": {"e": 1}}}}}),
    );
    req.filters.insert(
        "_internal".to_string(),
        json!({"a": {"b": {"c": {"d": {"e": 1}}}}}),
    );
    validate_request_default(&req)
        .expect("操作符和内部字段由后续解析器处理，validate_request 应跳过深度校验");
}

#[test]
fn validate_filter_rejects_wide_shallow_value_node_bomb() {
    let mut req = base_select_request();
    let huge_array = vec![json!(0); 100_001];
    req.filters
        .insert("tags".to_string(), Value::Array(huge_array));
    assert_validation_error(validate_request_default(&req));
}

#[test]
fn validate_rejects_data_payload_over_sixteen_mb() {
    let mut req = base_select_request();
    req.data = json!("x".repeat(16 * 1024 * 1024));
    assert_capacity_error(validate_request_default(&req));
}

#[test]
fn request_transaction_id_prefers_via_over_data() {
    let mut req = base_select_request();
    req.via
        .insert("transaction_id".to_string(), "via-tx".to_string());
    req.data = json!({"transaction_id": "data-tx"});
    assert_eq!(req.transaction_id(), Some("via-tx"));
}

#[test]
fn request_transaction_id_falls_back_to_data_string_only() {
    let mut req = base_select_request();
    req.data = json!({"transaction_id": "data-tx"});
    assert_eq!(req.transaction_id(), Some("data-tx"));

    req.data = json!({"transaction_id": 123});
    assert_eq!(req.transaction_id(), None);
}

#[test]
fn request_data_map_and_array_handle_object_array_and_scalars() {
    let mut req = base_select_request();
    req.data = json!({"id": 1, "name": "alice"});
    assert_eq!(req.data_map().get("id"), Some(&json!(1)));
    assert_eq!(req.data_array().len(), 1);
    assert!(!req.is_bulk());

    req.data = json!([{"id": 1}, 42, {"id": 2}]);
    assert_eq!(
        req.data_map().get("id"),
        Some(&json!(1)),
        "data_map 应只取首个对象"
    );
    let arr = req.data_array();
    assert_eq!(arr.len(), 2, "data_array 应跳过非对象元素");
    assert_eq!(arr[0].get("id"), Some(&json!(1)));
    assert_eq!(arr[1].get("id"), Some(&json!(2)));
    assert!(req.is_bulk());

    req.data = json!(null);
    assert!(req.data_map().is_empty());
    assert!(req.data_array().is_empty());
    assert!(!req.is_bulk());
}

#[test]
fn operation_serde_names_and_aliases_are_stable() {
    let dedup = serde_json::to_value(DsqpOperation::DedupCheck).expect("序列化失败");
    assert_eq!(dedup, json!("dedup_check"));

    let vector_legacy: DsqpOperation =
        serde_json::from_value(json!("vectorsearch")).expect("旧名称应兼容");
    assert_eq!(vector_legacy, DsqpOperation::VectorSearch);

    let vector_snake: DsqpOperation =
        serde_json::from_value(json!("vector_search")).expect("snake_case alias 应兼容");
    assert_eq!(vector_snake, DsqpOperation::VectorSearch);

    let diskann_snake: DsqpOperation =
        serde_json::from_value(json!("disk_ann_search")).expect("disk_ann_search alias 应兼容");
    assert_eq!(diskann_snake, DsqpOperation::DiskAnnSearch);
}

#[test]
fn all_operation_names_have_no_duplicates_and_match_display() {
    let names = DsqpOperation::all_operation_names();
    let unique: std::collections::HashSet<_> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "操作名列表不应包含重复项");
    assert!(names.contains(&"select"));
    assert!(names.contains(&"metrics"));
    assert!(names.contains(&"diskann_search"));
}

#[test]
fn serde_default_request_keeps_empty_maps_and_object_data() {
    let req: DsqpRequest = serde_json::from_value(json!({"operation":"select","table":"users"}))
        .expect("最小请求应可反序列化");
    assert_eq!(req.operation, DsqpOperation::Select);
    assert_eq!(req.table, "users");
    assert!(req.filters.is_empty());
    assert!(req.fields.is_empty());
    assert_eq!(req.data, json!({}));
}

#[test]
fn request_data_map_array_first_non_object_does_not_scan_later_objects() {
    let req = DsqpRequest {
        table: "users".to_string(),
        data: json!([null, {"id": 2}]),
        ..DsqpRequest::default()
    };
    assert!(
        req.data_map().is_empty(),
        "data_map 只代表单条操作，不应跳过首元素去找后续对象"
    );
    assert_eq!(req.data_array().len(), 1);
}

#[test]
fn validate_respects_caller_limit_when_smaller_than_absolute_limit() {
    let mut req = base_select_request();
    req.pagination = Some(Pagination {
        limit: 11,
        offset: 0,
    });
    assert_capacity_error(validate_request(&req, 10));

    req.pagination = Some(Pagination {
        limit: 10,
        offset: 0,
    });
    validate_request(&req, 10).expect("limit 等于调用方上限应允许");
}

#[test]
fn parse_simple_ops_use_safe_defaults_for_wrong_shapes() {
    match parse_filter("tags", &json!({"$in": "not-array"})) {
        FilterOp::In(values) => assert!(values.is_empty()),
        other => panic!("$in 非数组应安全降级为空数组，实际为 {other:?}"),
    }
    match parse_filter("name", &json!({"$like": 123})) {
        FilterOp::Like(pattern) => assert!(pattern.is_empty()),
        other => panic!("$like 非字符串应安全降级为空字符串，实际为 {other:?}"),
    }
    match parse_filter("tags", &json!({"$size": -1})) {
        FilterOp::Size(size) => assert_eq!(size, 0),
        other => panic!("$size 非 u64 应安全降级为 0，实际为 {other:?}"),
    }
}
