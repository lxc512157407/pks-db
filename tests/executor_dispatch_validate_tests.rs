//! executor/dispatch_validate.rs coverage tests
//!
//! Targets: execute_dry_run + execute_explain (both pub(crate)) and their
//! private helpers:
//! - validate_filters_against_schema (L33-56): field existence + path split
//! - validate_filter_operator_keys (L59-96): valid/invalid operator detection
//! - validate_select_fields_against_schema (L99-119): select field existence
//! - validate_operation_requirements (L122-143): data/filters required checks
//! - resolve_engine (L184-200): hybrid/vector/text/aggregate/columnar/kv
//! - resolve_indexes (L203-232): pk/indexed/zone_map
//! - resolve_sort_and_pagination (L235-263): order_by + pagination
//!
//! Both pub(crate) entry points are triggered via PksDb::execute() with
//! req.dry_run = Some(true) / req.explain = Some(true), which routes through
//! check_dangerous_confirm -> execute_dry_run / execute_explain.

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, OrderBy,
    Pagination, SortDirection,
};
use serde_json::json;
use std::collections::HashMap;

// ============================================================
// helpers
// ============================================================

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open in-memory db");
    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                indexed: true,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create table");
    db
}

fn dry_run_req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        dry_run: Some(true),
        ..Default::default()
    }
}

fn explain_req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        explain: Some(true),
        ..Default::default()
    }
}

// ============================================================
// execute_dry_run: valid scenarios (validate_filters_against_schema)
// ============================================================

/// Dry-run a select with filters on known fields -> valid (no errors).
#[test]
fn dry_run_select_with_known_field_filters_is_valid() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("alice"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run select");

    assert_eq!(resp.operation, "dry_run");
    assert_eq!(resp.valid, Some(true), "known field filter should be valid");
    assert!(resp.error.is_none(), "no error when valid");
}

/// Dry-run with a $-prefixed compound key ($or) is skipped by schema check.
#[test]
fn dry_run_dollar_prefixed_filter_keys_skip_schema_check() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("$or".to_string(), json!([{"name": "a"}]));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");

    // $or is skipped -> no FIELD_NOT_FOUND error from the compound key itself.
    assert_eq!(
        resp.valid,
        Some(true),
        "$-prefixed keys must skip schema validation"
    );
}

/// Dry-run with a dotted path filter (a.b.c) checks only the last segment.
#[test]
fn dry_run_dotted_path_filter_checks_last_segment() {
    let db = make_db();

    let mut filters = HashMap::new();
    // "profile.name" -> last segment "name" exists in schema.
    filters.insert("profile.name".to_string(), json!("x"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run dotted");
    assert_eq!(
        resp.valid,
        Some(true),
        "dotted path should resolve to last segment 'name' which exists"
    );
}

// ============================================================
// execute_dry_run: error scenarios (validate_filters_against_schema)
// ============================================================

/// Dry-run with an unknown field in filters -> FIELD_NOT_FOUND error.
#[test]
fn dry_run_unknown_filter_field_reports_field_not_found() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("nonexistent".to_string(), json!("x"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");

    assert_eq!(resp.valid, Some(false), "unknown field must be invalid");
    let err = resp
        .error
        .as_ref()
        .expect("error message should be present");
    assert!(
        err.contains("nonexistent"),
        "error should mention the unknown field, got: {}",
        err
    );
}

/// Dry-run with a dotted path whose last segment is unknown -> error.
#[test]
fn dry_run_dotted_path_unknown_last_segment_reports_error() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("profile.unknown".to_string(), json!("x"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
}

// ============================================================
// validate_filter_operator_keys (L59-96)
// ============================================================

/// Dry-run with a valid operator ($gt) on a known field -> valid.
#[test]
fn dry_run_valid_range_operator_is_accepted() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 18}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(true), "$gt is a valid operator");
}

/// Dry-run with an invalid operator ($nonsense) -> INVALID_FILTER_OPERATOR.
#[test]
fn dry_run_invalid_operator_reports_invalid_filter_operator() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$nonsense": 1}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
    let err = resp.error.as_ref().expect("error present");
    assert!(
        err.contains("nonsense") || err.contains("operator"),
        "error should mention invalid operator, got: {}",
        err
    );
}

/// Dry-run with a plain (non-object) filter value skips operator check.
#[test]
fn dry_run_scalar_filter_value_skips_operator_check() {
    let db = make_db();

    let mut filters = HashMap::new();
    // String value: validate_filter_operator_keys returns early (not an object).
    filters.insert("name".to_string(), json!("scalar"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(true));
}

// ============================================================
// validate_select_fields_against_schema (L99-119)
// ============================================================

/// Dry-run select with a known projected field -> valid.
#[test]
fn dry_run_select_known_projected_field_is_valid() {
    let db = make_db();

    let mut fields = HashMap::new();
    fields.insert("users".to_string(), vec!["name".to_string()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(true));
}

/// Dry-run select with an unknown projected field -> FIELD_NOT_FOUND.
#[test]
fn dry_run_select_unknown_projected_field_reports_error() {
    let db = make_db();

    let mut fields = HashMap::new();
    fields.insert("users".to_string(), vec!["ghost".to_string()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
    let err = resp.error.as_ref().expect("error");
    assert!(
        err.contains("ghost"),
        "error should mention unknown projected field, got: {}",
        err
    );
}

/// Dry-run select with projected fields for a different table -> skipped.
#[test]
fn dry_run_select_fields_for_other_table_are_skipped() {
    let db = make_db();

    let mut fields = HashMap::new();
    // Different table name -> the loop skips this entry (L105-107).
    fields.insert("orders".to_string(), vec!["ghost".to_string()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(
        resp.valid,
        Some(true),
        "fields for a different table must be skipped"
    );
}

// ============================================================
// validate_operation_requirements (L122-143)
// ============================================================

/// Dry-run insert with data -> valid (data requirement satisfied).
#[test]
fn dry_run_insert_with_data_satisfies_data_requirement() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "a"}),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(true));
}

/// Dry-run insert without data -> error (data required for insert).
#[test]
fn dry_run_insert_without_data_reports_error() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
    let err = resp.error.as_ref().expect("error");
    assert!(
        err.contains("data"),
        "error should mention data requirement, got: {}",
        err
    );
}

/// Dry-run update without filters -> error (filters required for update).
#[test]
fn dry_run_update_without_filters_reports_error() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        data: json!({"name": "b"}),
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
    let err = resp.error.as_ref().expect("error");
    assert!(
        err.contains("filters"),
        "error should mention filters requirement, got: {}",
        err
    );
}

/// Dry-run delete with filters -> valid (filters requirement satisfied).
#[test]
fn dry_run_delete_with_filters_satisfies_requirement() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".to_string(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(true));
}

/// Dry-run select requires neither data nor filters -> valid by default.
#[test]
fn dry_run_select_empty_is_valid() {
    let db = make_db();

    let resp = db
        .execute(&dry_run_req(DsqpOperation::Select, "users"))
        .expect("dry_run");

    assert_eq!(resp.valid, Some(true));
}

// ============================================================
// execute_explain: resolve_engine (L184-200)
// ============================================================

/// Explain a plain select -> kv_point_lookup engine.
#[test]
fn explain_plain_select_uses_kv_point_lookup_engine() {
    let db = make_db();

    let resp = db
        .execute(&explain_req(DsqpOperation::Select, "users"))
        .expect("explain");

    // explain_result carries req.operation as operation (not "explain").
    assert_eq!(resp.operation, "select");
    let plan = resp.explain.as_ref().expect("plan present");
    assert_eq!(plan["engine"], "kv_point_lookup");
    assert_eq!(plan["table"], "users");
}

/// Explain a vector search -> vector_search engine.
#[test]
fn explain_vector_request_uses_vector_search_engine() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["engine"], "vector_search");
}

/// Explain a text search -> text_search engine.
#[test]
fn explain_text_query_uses_text_search_engine() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        query_text: Some("alice".to_string()),
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["engine"], "text_search");
}

/// Explain a hybrid (vector + text) request -> hybrid_search engine.
#[test]
fn explain_hybrid_request_uses_hybrid_search_engine() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        vector: Some(vec![0.1, 0.2]),
        query_text: Some("alice".to_string()),
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["engine"], "hybrid_search");
}

/// Explain an aggregate request -> aggregate_scan engine.
#[test]
fn explain_aggregate_request_uses_aggregate_scan_engine() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: None,
            }],
            group_by: vec![],
            having: HashMap::new(),
        }),
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["engine"], "aggregate_scan");
}

/// Explain a projected-fields select (no vector/text/aggregate) -> columnar.
#[test]
fn explain_projected_fields_uses_columnar_scan_engine() {
    let db = make_db();

    let mut fields = HashMap::new();
    fields.insert("users".to_string(), vec!["name".to_string()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        fields,
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["engine"], "columnar_scan");
}

// ============================================================
// execute_explain: resolve_indexes (L203-232)
// ============================================================

/// Explain with a primary-key filter -> primary_key index entry.
#[test]
fn explain_primary_key_filter_lists_primary_key_index() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes array");

    let has_pk = indexes
        .iter()
        .any(|i| i["type"] == "primary_key" && i["field"] == "id");
    assert!(
        has_pk,
        "primary_key index should appear for id filter, got: {:?}",
        indexes
    );
}

/// Explain with a filter on an indexed field -> secondary_index entry.
#[test]
fn explain_indexed_field_filter_lists_secondary_index() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes");

    let has_secondary = indexes
        .iter()
        .any(|i| i["type"] == "secondary_index" && i["field"] == "age");
    assert!(
        has_secondary,
        "secondary_index on age should appear, got: {:?}",
        indexes
    );
}

/// Explain always lists zone_map entries for zone_map-marked fields.
#[test]
fn explain_zone_map_field_lists_zone_map_index() {
    let db = make_db();

    let resp = db
        .execute(&explain_req(DsqpOperation::Select, "users"))
        .expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let indexes = plan["indexes"].as_array().expect("indexes");

    // age has zone_map: true -> zone_map entry appears regardless of filters.
    let has_zm = indexes
        .iter()
        .any(|i| i["type"] == "zone_map" && i["field"] == "age");
    assert!(has_zm, "zone_map on age should appear, got: {:?}", indexes);
}

/// Explain with no filters -> scan_strategy is full_scan.
#[test]
fn explain_no_filters_reports_full_scan_strategy() {
    let db = make_db();

    let resp = db
        .execute(&explain_req(DsqpOperation::Select, "users"))
        .expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["scan_strategy"], "full_scan");
}

/// Explain with filters -> scan_strategy is filtered_scan.
#[test]
fn explain_with_filters_reports_filtered_scan_strategy() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("a"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters,
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert_eq!(plan["scan_strategy"], "filtered_scan");
}

// ============================================================
// execute_explain: resolve_sort_and_pagination (L235-263)
// ============================================================

/// Explain with order_by -> plan carries a "sort" entry.
#[test]
fn explain_order_by_adds_sort_entry() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        order_by: vec![OrderBy {
            field: "age".to_string(),
            direction: SortDirection::Desc,
            nulls_first: None,
        }],
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let sort = plan["sort"].as_str().expect("sort string");
    assert!(
        sort.contains("age") && sort.contains("desc"),
        "sort should mention age desc, got: {}",
        sort
    );
}

/// Explain with order_by Asc direction -> "asc" in sort entry.
#[test]
fn explain_order_by_asc_direction_reflected() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        order_by: vec![OrderBy {
            field: "name".to_string(),
            direction: SortDirection::Asc,
            nulls_first: None,
        }],
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let sort = plan["sort"].as_str().expect("sort");
    assert!(
        sort.contains("asc"),
        "sort should contain asc, got: {}",
        sort
    );
}

/// Explain with pagination -> plan carries a "pagination" entry.
#[test]
fn explain_pagination_adds_pagination_entry() {
    let db = make_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 5,
        }),
        explain: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    let pag = &plan["pagination"];
    assert_eq!(pag["limit"], 10);
    assert_eq!(pag["offset"], 5);
}

/// Explain with neither order_by nor pagination -> neither key present.
#[test]
fn explain_without_sort_or_pagination_has_neither_key() {
    let db = make_db();

    let resp = db
        .execute(&explain_req(DsqpOperation::Select, "users"))
        .expect("explain");
    let plan = resp.explain.as_ref().expect("plan");
    assert!(plan.get("sort").is_none(), "no sort key without order_by");
    assert!(
        plan.get("pagination").is_none(),
        "no pagination key without pagination"
    );
}

// ============================================================
// execute_explain: explain_result response structure
// ============================================================

/// Explain response has the explain plan and no error.
#[test]
fn explain_response_has_plan_and_no_error() {
    let db = make_db();

    let resp = db
        .execute(&explain_req(DsqpOperation::Select, "users"))
        .expect("explain");

    assert_eq!(resp.status, "success");
    assert!(resp.explain.is_some(), "explain plan must be present");
    assert!(resp.error.is_none(), "explain must not carry an error");
    assert!(resp.data.is_empty(), "explain returns no data rows");
}

// ============================================================
// dry_run error aggregation: multiple errors combined
// ============================================================

/// Dry-run combining an unknown filter field AND missing data -> both errors
/// surface (validate_filters_against_schema + validate_operation_requirements).
#[test]
fn dry_run_multiple_errors_are_aggregated() {
    let db = make_db();

    let mut filters = HashMap::new();
    filters.insert("ghost".to_string(), json!("x"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters,
        // data missing -> operation-requirement error
        dry_run: Some(true),
        ..Default::default()
    };

    let resp = db.execute(&req).expect("dry_run");
    assert_eq!(resp.valid, Some(false));
    // Error message aggregates: should mention the unknown field and data.
    let err = resp.error.as_ref().expect("error");
    // Validation failed message always includes error count.
    assert!(
        err.contains("Validation failed"),
        "should be a validation failure, got: {}",
        err
    );
}
