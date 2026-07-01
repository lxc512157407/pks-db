//! JOIN 边界/异常驱动测试 — ROUND-BugHunt-03
//!
//! 目标：测出 join/helpers 中的真实边界 bug。
//! 聚焦：路径空切片、NaN 排序、offset/limit 溢出、空 target_map、复合条件异常。

use pks_db::executor::compound::join::DsqpExecutor;
use pks_db::executor::join::helpers::{
    build_null_row_template, collect_join_keys, resolve_hop_join_key_field,
    MAX_JOIN_RESULT_ROWS,
};
use pks_db::entity::{JoinHop, RelationGraph};
use pks_db::protocol::{DsqpResponse, SortDirection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空路径）：resolve_hop_join_key_field 空路径 panic
// ══════════════════════════════════════════════════════════════

/// resolve_hop_join_key_field 在空路径上访问 path[0] 会 panic。
/// 不变量：空路径应返回安全默认值而非 panic。
#[test]
fn bughunt03_resolve_hop_join_key_field_empty_path_must_not_panic() {
    let empty_path: Vec<JoinHop> = vec![];

    let result = catch_unwind(AssertUnwindSafe(|| {
        resolve_hop_join_key_field(&empty_path, 0)
    }));

    assert!(
        result.is_ok(),
        "resolve_hop_join_key_field 空路径不应 panic，实际 panic: {:?}",
        result.err()
    );
}

/// resolve_hop_join_key_field 在 hop_idx >= path.len() 时越界访问。
/// 不变量：越界索引应返回安全默认值。
#[test]
fn bughunt03_resolve_hop_join_key_field_out_of_bounds_must_not_panic() {
    let path = vec![JoinHop {
        table: "t1".to_string(),
        source_key: "id".to_string(),
        target_key: "ref_id".to_string(),
        rel_type: "has".to_string(),
    }];

    let result = catch_unwind(AssertUnwindSafe(|| {
        resolve_hop_join_key_field(&path, 10) // hop_idx 远大于路径长度
    }));

    assert!(
        result.is_ok(),
        "resolve_hop_join_key_field 越界索引不应 panic，实际 panic: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空 map）：build_null_row_template 空 target_map
// ══════════════════════════════════════════════════════════════

/// build_null_row_template 在 LEFT JOIN + 空 target_map 时返回空 HashMap。
/// 不变量：LEFT JOIN 即使无匹配也应填充空字段模板。
#[test]
fn bughunt03_build_null_row_template_left_join_empty_map() {
    let empty_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();

    let null_row = build_null_row_template(&empty_map, true);

    // 空 target_map 时 LEFT JOIN 的 null_row 应为空（无字段可填充）
    // 这是合理行为——没有样本就无法知道要填充哪些字段
    // 但需要验证不会 panic
    assert_eq!(null_row.len(), 0, "空 target_map 时 LEFT JOIN null_row 应为空");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空路径集合）：collect_join_keys 空路径
// ══════════════════════════════════════════════════════════════

/// collect_join_keys 在空路径集合上应返回空 HashSet。
#[test]
fn bughunt03_collect_join_keys_empty_paths() {
    let empty_paths: HashMap<String, Vec<JoinHop>> = HashMap::new();

    let keys = collect_join_keys(&empty_paths);
    assert!(keys.is_empty(), "空路径集合应返回空 HashSet");
}

/// collect_join_keys 在路径为空向量时应跳过（filter_map 已处理）。
#[test]
fn bughunt03_collect_join_keys_paths_with_empty_vectors() {
    let paths: HashMap<String, Vec<JoinHop>> = HashMap::from([
        ("t1".to_string(), vec![]),
        ("t2".to_string(), vec![]),
    ]);

    let keys = collect_join_keys(&paths);
    assert!(keys.is_empty(), "所有路径为空时应返回空 HashSet");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·排序）：compare_join_order_values NaN/Inf
// ══════════════════════════════════════════════════════════════

/// compare_join_order_values 在 NaN 上调用 total_cmp 会 panic。
/// 不变量：NaN 参与排序不应 panic。
#[test]
fn bughunt03_compare_join_order_values_nan_must_not_panic() {
    let a: HashMap<String, Value> = HashMap::from([("score".to_string(), Value::Number(serde_json::Number::from_f64(f64::NAN).unwrap()))]);
    let b: HashMap<String, Value> = HashMap::from([("score".to_string(), json!(42))]);

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::compare_join_order_values(&a, &b, "score", false)
    }));

    assert!(
        result.is_ok(),
        "compare_join_order_values NaN 不应 panic，实际 panic: {:?}",
        result.err()
    );
}

/// compare_join_order_values 在 Infinity 上调用 total_cmp 不会 panic（Infinity 是可比较的）。
#[test]
fn bughunt03_compare_join_order_values_infinity() {
    let a: HashMap<String, Value> = HashMap::from([("score".to_string(), Value::Number(serde_json::Number::from_f64(f64::INFINITY).unwrap()))]);
    let b: HashMap<String, Value> = HashMap::from([("score".to_string(), json!(42))]);

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::compare_join_order_values(&a, &b, "score", false)
    }));

    assert!(
        result.is_ok(),
        "compare_join_order_values Infinity 不应 panic"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·分页）：paginate_join_response offset/limit 溢出
// ══════════════════════════════════════════════════════════════

/// paginate_join_response 在 u64 offset/limit 转换为 usize 时可能溢出。
/// 不变量：u64::MAX 不应 panic。
#[test]
fn bughunt03_paginate_join_response_u64_max_offset_must_not_panic() {
    let mut response = DsqpResponse {
        data: vec![
            HashMap::from([("id".to_string(), json!(1))]),
            HashMap::from([("id".to_string(), json!(2))]),
        ],
        ..Default::default()
    };

    let req = crate::protocol::DsqpRequest {
        pagination: Some(crate::protocol::Pagination {
            offset: u64::MAX,
            limit: 10,
        }),
        ..Default::default()
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::paginate_join_response(&mut response, &req, 1000)
    }));

    assert!(
        result.is_ok(),
        "paginate_join_response u64::MAX offset 不应 panic，实际 panic: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 E（异常·边界）：MAX_JOIN_RESULT_ROWS 边界
// ══════════════════════════════════════════════════════════════

/// MAX_JOIN_RESULT_ROWS 常量值验证（确保不是 0）。
#[test]
fn bughunt03_max_join_result_rows_not_zero() {
    assert!(
        MAX_JOIN_RESULT_ROWS > 0,
        "MAX_JOIN_RESULT_ROWS 不应为 0，否则所有 JOIN 结果都会被截断"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·复合条件）：apply_*_on_join_response 空/异常输入
// ══════════════════════════════════════════════════════════════

/// apply_not_on_join_response 在 compound_not 为 Null 时不应 panic。
#[test]
fn bughunt03_apply_not_null_value() {
    let mut response = DsqpResponse {
        data: vec![HashMap::from([("id".to_string(), json!(1))])],
        ..Default::default()
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::apply_not_on_join_response(&mut response, Some(&Value::Null))
    }));

    assert!(
        result.is_ok(),
        "apply_not_on_join_response Null 值不应 panic"
    );
}

/// apply_nor_on_join_response 在 compound_nor 非数组时不应 panic。
#[test]
fn bughunt03_apply_nor_non_array() {
    let mut response = DsqpResponse {
        data: vec![HashMap::from([("id".to_string(), json!(1))])],
        ..Default::default()
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::apply_nor_on_join_response(&mut response, Some(&json!("not_an_array")))
    }));

    assert!(
        result.is_ok(),
        "apply_nor_on_join_response 非数组不应 panic"
    );
}

/// apply_and_on_join_response 在 compound_and 非数组时不应 panic。
#[test]
fn bughunt03_apply_and_non_array() {
    let mut response = DsqpResponse {
        data: vec![HashMap::from([("id".to_string(), json!(1))])],
        ..Default::default()
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        DsqpExecutor::apply_and_on_join_response(&mut response, Some(&json!("not_an_array")))
    }));

    assert!(
        result.is_ok(),
        "apply_and_on_join_response 非数组不应 panic"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·排序）：compare_join_order_values 缺失字段语义
// ══════════════════════════════════════════════════════════════

/// compare_join_order_values 缺失字段排在末尾（asc）和开头（desc）语义验证。
#[test]
fn bughunt03_compare_missing_field_semantics() {
    let with_field: HashMap<String, Value> = HashMap::from([("score".to_string(), json!(100))]);
    let without_field: HashMap<String, Value> = HashMap::new();

    let asc_cmp = DsqpExecutor::compare_join_order_values(&with_field, &without_field, "score", false);
    let desc_cmp = DsqpExecutor::compare_join_order_values(&with_field, &without_field, "score", true);

    assert!(
        asc_cmp == std::cmp::Ordering::Less,
        "asc 时带字段应排在不带字段前面"
    );
    assert!(
        desc_cmp == std::cmp::Ordering::Greater,
        "desc 时带字段应排在不带字段前面"
    );
}

/// compare_join_order_values 双方都缺失字段时应相等。
#[test]
fn bughunt03_compare_both_missing_field_equal() {
    let a: HashMap<String, Value> = HashMap::new();
    let b: HashMap<String, Value> = HashMap::new();

    let cmp = DsqpExecutor::compare_join_order_values(&a, &b, "nonexistent", false);
    assert_eq!(cmp, std::cmp::Ordering::Equal, "双方缺失字段应相等");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·路径验证）：validate_join_paths 空 join_tables
// ══════════════════════════════════════════════════════════════

/// validate_join_paths 在空 join_tables 时应返回空路径映射。
#[test]
fn bughunt03_validate_join_paths_empty_tables() {
    use pks_db::executor::join::helpers::validate_join_paths;

    let graph = RelationGraph::default();
    let via: HashMap<String, String> = HashMap::new();

    let result = validate_join_paths("source", &[], &via, &graph);

    assert!(result.is_ok(), "空 join_tables 应返回 Ok");
    assert!(result.unwrap().is_empty(), "空 join_tables 应返回空路径映射");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·构建响应）：build_join_response 空结果
// ══════════════════════════════════════════════════════════════

/// build_join_response 在空结果行时应返回空数据的成功响应。
#[test]
fn bughunt03_build_join_response_empty_rows() {
    use pks_db::executor::join::helpers::build_join_response;

    let result = build_join_response(vec![], "test_table");

    assert!(result.is_ok(), "空结果行应返回 Ok");
    let response = result.unwrap();
    assert_eq!(response.data.len(), 0, "空结果行时 data 应为空");
    assert_eq!(response.total, Some(0), "空结果行时 total 应为 0");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·字段安全）：apply_join_field_security 空数据
// ══════════════════════════════════════════════════════════════

/// apply_join_field_security 在空数据时不应 panic。
#[test]
fn bughunt03_apply_join_field_security_empty_data() {
    use crate::protocol::DsqpRequest;

    let executor = crate::executor::DsqpExecutor::new_for_test();
    let mut response = DsqpResponse {
        data: vec![],
        ..Default::default()
    };
    let req = DsqpRequest {
        table: "test".to_string(),
        sensitive: None,
        ..Default::default()
    };

    let result = catch_unwind(AssertUnwindSafe(|| {
        executor.apply_join_field_security(&mut response, &req)
    }));

    assert!(
        result.is_ok(),
        "apply_join_field_security 空数据不应 panic"
    );
}
