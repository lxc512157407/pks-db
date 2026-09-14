//! paper_ops::helpers 单元测试（铁律 16：pub(super)/私有纯函数 src/ 内嵌）。
//!
//! 覆盖视图参数解析（parse_create_view_params/parse_view_type）+ 响应构建
//! （build_view_created/error/query_response、invalid_view_response、batch_search_store_not_found）
//! + parse_batch_search_params 默认值。排除 collect_batch_search_results（VectorStore 耦合）。
//!   既有 tests/paper_operations_helpers_tests.rs 走 public API 无法直达这些 helper（16.60% 根因）。

use super::*;
use crate::storage::materialized_view::{AggFn, ViewQueryResult};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 构造单字段 HashMap。
fn data_map(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ===== parse_create_view_params =====

/// 合法 view_name 返回 (name, 默认 view_type="projection")。
#[test]
fn parse_create_view_params_returns_name_and_default_type() {
    let data = data_map(&[("view_name", json!("myview"))]);

    let result = parse_create_view_params(&data);

    assert_eq!(
        result,
        Some(("myview".to_string(), "projection".to_string()))
    );
}

/// 空 view_name 返回 None。
#[test]
fn parse_create_view_params_returns_none_for_empty_name() {
    let data = data_map(&[]); // 无 view_name → unwrap_or("")

    let result = parse_create_view_params(&data);

    assert!(result.is_none(), "空 view_name 应返回 None");
}

/// 显式 view_type 被保留。
#[test]
fn parse_create_view_params_preserves_explicit_type() {
    let data = data_map(&[
        ("view_name", json!("v2")),
        ("view_type", json!("aggregate")),
    ]);

    let result = parse_create_view_params(&data);

    assert_eq!(result, Some(("v2".to_string(), "aggregate".to_string())));
}

// ===== parse_view_type =====

/// projection 类型解析为 Projection{fields}。
#[test]
fn parse_view_type_projection_with_fields() {
    let data = data_map(&[
        ("view_type", json!("projection")),
        ("fields", json!(["a", "b"])),
    ]);

    let result = parse_view_type(&data);

    match result {
        Some(crate::storage::materialized_view::ViewType::Projection { fields }) => {
            assert_eq!(fields, vec!["a".to_string(), "b".to_string()]);
        }
        _ => panic!("期望 Projection，实际: {:?}", result),
    }
}

/// filter 类型解析为 Filter{condition}。
#[test]
fn parse_view_type_filter_with_condition() {
    let data = data_map(&[
        ("view_type", json!("filter")),
        ("condition", json!({"age": {"$gte": 18}})),
    ]);

    let result = parse_view_type(&data);

    assert!(matches!(
        result,
        Some(crate::storage::materialized_view::ViewType::Filter { .. })
    ));
}

/// aggregate 类型默认 field=id、function=count。
#[test]
fn parse_view_type_aggregate_defaults() {
    let data = data_map(&[("view_type", json!("aggregate"))]);

    let result = parse_view_type(&data);

    match result {
        Some(crate::storage::materialized_view::ViewType::Aggregate { field, function }) => {
            assert_eq!(field, "id", "默认 field 应为 id");
            assert!(matches!(function, AggFn::Count), "默认 function 应为 Count");
        }
        _ => panic!("期望 Aggregate，实际: {:?}", result),
    }
}

/// aggregate + function=sum 解析正确。
#[test]
fn parse_view_type_aggregate_sum() {
    let data = data_map(&[
        ("view_type", json!("aggregate")),
        ("field", json!("amount")),
        ("function", json!("sum")),
    ]);

    let result = parse_view_type(&data);

    match result {
        Some(crate::storage::materialized_view::ViewType::Aggregate { field, function }) => {
            assert_eq!(field, "amount");
            assert!(matches!(function, AggFn::Sum));
        }
        _ => panic!("期望 Aggregate Sum"),
    }
}

/// 未知 view_type 返回 None。
#[test]
fn parse_view_type_unknown_returns_none() {
    let data = data_map(&[("view_type", json!("unknown_type"))]);

    let result = parse_view_type(&data);

    assert!(result.is_none(), "未知 view_type 应返回 None");
}

// ===== 响应构建 =====

/// build_view_created_response 返回 success 状态含 view_name/type。
#[test]
fn build_view_created_response_has_success_status() {
    let resp = build_view_created_response("myview", "projection", "t1");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "create_view");
    assert_eq!(resp.table, "t1");
    assert_eq!(resp.data[0].get("view_name"), Some(&json!("myview")));
    assert_eq!(resp.data[0].get("status"), Some(&json!("created")));
}

/// build_view_error_response 返回 error 状态 + InternalError 码。
#[test]
fn build_view_error_response_has_error_status() {
    let resp = build_view_error_response("boom".into(), "t1");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.error.as_deref(), Some("boom"));
    assert_eq!(
        resp.error_code,
        Some(crate::protocol::DsqpErrorCode::InternalError)
    );
}

/// build_view_query_response 对 Rows 结果设置 total=行数。
#[test]
fn build_view_query_response_rows_sets_total() {
    let rows = vec![
        HashMap::from([("a".to_string(), json!(1))]),
        HashMap::from([("a".to_string(), json!(2))]),
    ];
    let result = ViewQueryResult::Rows(rows);

    let resp = build_view_query_response(result, "t1");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2), "Rows 结果 total 应为行数");
    assert_eq!(resp.data.len(), 2);
}

/// build_view_query_response 对 Aggregate 结果 total=1。
#[test]
fn build_view_query_response_aggregate_total_one() {
    let agg = HashMap::from([("count".to_string(), json!(42))]);
    let result = ViewQueryResult::Aggregate(agg);

    let resp = build_view_query_response(result, "t1");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1), "Aggregate 结果 total 应为 1");
    assert_eq!(resp.data[0].get("count"), Some(&json!(42)));
}

/// invalid_view_response 返回 error + InvalidRequest 码。
#[test]
fn invalid_view_response_has_invalid_request_code() {
    let resp = invalid_view_response("t1", "bad params".into());

    assert_eq!(resp.status, "error");
    assert_eq!(resp.operation, "create_view");
    assert_eq!(resp.error.as_deref(), Some("bad params"));
    assert_eq!(
        resp.error_code,
        Some(crate::protocol::DsqpErrorCode::InvalidRequest)
    );
}

/// batch_search_store_not_found 返回 TableNotFound 错误码。
#[cfg(feature = "vector-search")]
#[test]
fn batch_search_store_not_found_has_table_not_found_code() {
    let resp = batch_search_store_not_found("vtab");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.operation, "batch_vector_search");
    assert_eq!(resp.table, "vtab");
    assert_eq!(
        resp.error_code,
        Some(crate::protocol::DsqpErrorCode::TableNotFound)
    );
}

// ===== parse_batch_search_params =====

/// 无 queries/k 时返回空 queries + 默认 k=10。
#[cfg(feature = "vector-search")]
#[test]
fn parse_batch_search_params_defaults_k_to_ten() {
    let req = crate::protocol::DsqpRequest::default();

    let (queries, k) = parse_batch_search_params(&req);

    assert!(queries.is_empty(), "无 queries 应返回空");
    assert_eq!(k, 10, "缺省 k 应为 10");
}
