//! executor/graph_ops.rs coverage tests
//!
//! 覆盖 DsqpExecutor::execute_graph_add_edge 和 execute_graph_query_edge 的所有分支：
//! - add_edge：from/to 字符串解析 + i64 数字解析双路径 + 缺失校验
//!   + weight 默认值/负数/溢出/NaN/INFINITY 校验 + weight*1000 缩放
//! - query_edge：表不存在空响应 + from+to 都有结果 + from 或 to 缺失空数组
//! - 端到端往返：add_edge 后 query_edge 验证 estimated_weight 缩放

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::{Value, json};
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("failed to create in-memory backend"));
    DsqpExecutor::new(storage)
}

fn add_edge_req(table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

fn query_edge_req(table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

// ============================================================
// execute_graph_add_edge - 字符串端点路径
// ============================================================

/// 字符串 from/to 端点应成功添加边（as_str 分支）。
#[test]
fn add_edge_with_string_endpoints_succeeds() {
    let executor = make_executor();
    let req = add_edge_req("g1", json!({"from": "alice", "to": "bob"}));

    let resp = executor
        .execute_graph_add_edge(&req)
        .expect("string endpoints should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "GraphAddEdge");
    assert_eq!(resp.table, "g1");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["from"], "alice");
    assert_eq!(resp.data[0]["to"], "bob");
    assert_eq!(resp.data[0]["weight"], json!(1.0), "默认 weight 应为 1.0");
}

// ============================================================
// execute_graph_add_edge - i64 数字端点路径
// ============================================================

/// i64 from/to 端点应成功添加边（as_i64 fallback 分支），并转为字符串。
#[test]
fn add_edge_with_numeric_endpoints_succeeds() {
    let executor = make_executor();
    let req = add_edge_req("g2", json!({"from": 100, "to": 200, "weight": 2.5}));

    let resp = executor
        .execute_graph_add_edge(&req)
        .expect("numeric endpoints should succeed");

    assert_eq!(resp.status, "success");
    // 数字 100 被转为字符串 "100"
    assert_eq!(resp.data[0]["from"], json!("100"));
    assert_eq!(resp.data[0]["to"], json!("200"));
    assert_eq!(resp.data[0]["weight"], json!(2.5));
}

// ============================================================
// execute_graph_add_edge - 缺失字段校验
// ============================================================

/// from 字段缺失应返回 ValidationError。
#[test]
fn add_edge_missing_from_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req("g3", json!({"to": "bob"}));

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("missing from must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("from") || msg.contains("不能为空"),
        "错误应提及 from 缺失，实际：{}",
        msg
    );
}

/// to 字段缺失应返回 ValidationError。
#[test]
fn add_edge_missing_to_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req("g4", json!({"from": "alice"}));

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("missing to must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("to") || msg.contains("不能为空"),
        "错误应提及 to 缺失，实际：{}",
        msg
    );
}

// ============================================================
// execute_graph_add_edge - weight 校验
// ============================================================

/// weight 字段缺失时默认 1.0（unwrap_or 分支）。
#[test]
fn add_edge_default_weight_is_one() {
    let executor = make_executor();
    let req = add_edge_req("g5", json!({"from": "a", "to": "b"}));

    let resp = executor
        .execute_graph_add_edge(&req)
        .expect("default weight should succeed");

    assert_eq!(resp.data[0]["weight"], json!(1.0));
}

/// weight 为负数应返回 ValidationError（< 0.0 分支）。
#[test]
fn add_edge_negative_weight_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req("g6", json!({"from": "a", "to": "b", "weight": -0.5}));

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("negative weight must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("负数") || msg.contains("weight"),
        "错误应提及负数 weight，实际：{}",
        msg
    );
}

/// weight * 1000 溢出 u64 范围应返回 ValidationError（f64::MAX 分支）。
#[test]
fn add_edge_overflow_weight_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req("g7", json!({"from": "a", "to": "b", "weight": f64::MAX}));

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("overflow weight must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("超出") || msg.contains("范围"),
        "错误应提及溢出，实际：{}",
        msg
    );
}

/// weight 为 NaN 应返回 ValidationError（is_nan 分支）。
#[test]
fn add_edge_nan_weight_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req("g8", json!({"from": "a", "to": "b", "weight": f64::NAN}));

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("NaN weight must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("超出") || msg.contains("范围"),
        "NaN weight 错误应提及范围，实际：{}",
        msg
    );
}

/// weight 为 INFINITY 应返回 ValidationError（is_infinite 分支）。
#[test]
fn add_edge_infinity_weight_returns_validation_error() {
    let executor = make_executor();
    let req = add_edge_req(
        "g9",
        json!({"from": "a", "to": "b", "weight": f64::INFINITY}),
    );

    let err = executor
        .execute_graph_add_edge(&req)
        .expect_err("INFINITY weight must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("超出") || msg.contains("范围"),
        "INFINITY weight 错误应提及范围，实际：{}",
        msg
    );
}

/// 合法的非零 weight 应成功（happy path）。
#[test]
fn add_edge_custom_weight_succeeds() {
    let executor = make_executor();
    let req = add_edge_req("g10", json!({"from": "a", "to": "b", "weight": 1.5}));

    let resp = executor
        .execute_graph_add_edge(&req)
        .expect("custom weight should succeed");

    assert_eq!(resp.data[0]["weight"], json!(1.5));
}

// ============================================================
// execute_graph_query_edge - 表不存在
// ============================================================

/// 查询不存在的表应返回空结果 + total=0（None 分支）。
#[test]
fn query_edge_on_missing_table_returns_empty() {
    let executor = make_executor();
    let req = query_edge_req("ghost", json!({"from": "a", "to": "b"}));

    let resp = executor
        .execute_graph_query_edge(&req)
        .expect("missing table should return empty success");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "GraphQueryEdge");
    assert_eq!(resp.table, "ghost");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty(), "data 应为空数组");
}

// ============================================================
// execute_graph_query_edge - 有结果路径
// ============================================================

/// 添加边后查询 from+to 都有应返回结果（if let (Some, Some) 分支）。
#[test]
fn query_edge_with_both_endpoints_returns_result() {
    let executor = make_executor();

    // 添加边
    let _ = executor
        .execute_graph_add_edge(&add_edge_req("g11", json!({"from": "x", "to": "y"})))
        .expect("add_edge");

    // 查询
    let resp = executor
        .execute_graph_query_edge(&query_edge_req("g11", json!({"from": "x", "to": "y"})))
        .expect("query should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["from"], "x");
    assert_eq!(resp.data[0]["to"], "y");
    // estimated_weight 是 u64，应为 1.0*1000 = 1000
    let ew = resp.data[0]["estimated_weight"]
        .as_u64()
        .expect("estimated_weight u64");
    assert_eq!(ew, 1000, "1.0 * 1000 应为 1000");
    assert!(resp.data[0]["is_heavy"].is_boolean(), "is_heavy 应为布尔值");
}

/// 缺 from 时（None, Some）应返回空数组（if let 不匹配）。
#[test]
fn query_edge_missing_from_returns_empty() {
    let executor = make_executor();
    let _ = executor
        .execute_graph_add_edge(&add_edge_req("g12", json!({"from": "a", "to": "b"})))
        .expect("add_edge");

    let resp = executor
        .execute_graph_query_edge(&query_edge_req("g12", json!({"to": "b"})))
        .expect("query should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0), "缺 from 时 data 应为空");
}

/// 缺 to 时（Some, None）应返回空数组。
#[test]
fn query_edge_missing_to_returns_empty() {
    let executor = make_executor();
    let _ = executor
        .execute_graph_add_edge(&add_edge_req("g13", json!({"from": "a", "to": "b"})))
        .expect("add_edge");

    let resp = executor
        .execute_graph_query_edge(&query_edge_req("g13", json!({"from": "a"})))
        .expect("query should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0), "缺 to 时 data 应为空");
}

// ============================================================
// 端到端往返 - weight 缩放验证
// ============================================================

/// add_edge weight=1.5 后查询，estimated_weight 应为 1500（1.5*1000 round）。
#[test]
fn add_then_query_roundtrip_weight_scaling() {
    let executor = make_executor();
    let _ = executor
        .execute_graph_add_edge(&add_edge_req(
            "g14",
            json!({"from": "p", "to": "q", "weight": 1.5}),
        ))
        .expect("add_edge 1.5");

    let resp = executor
        .execute_graph_query_edge(&query_edge_req("g14", json!({"from": "p", "to": "q"})))
        .expect("query");

    let ew = resp.data[0]["estimated_weight"]
        .as_u64()
        .expect("estimated_weight");
    assert_eq!(ew, 1500, "weight=1.5 应缩放为 1500");
}

/// 重复 add_edge 同一条边后查询不应报错，estimated_weight 应为正值。
///
/// GraphStreamIndex 内部使用 Count-Min Sketch 等概率数据结构，
/// 同一条边多次 add_edge 的累积行为由 sketch 算法决定（可能累加、饱和或近似），
/// 不保证精确覆盖或精确累加。此处仅验证查询返回合法正值。
#[test]
fn add_twice_then_query_returns_positive_weight() {
    let executor = make_executor();
    let _ = executor
        .execute_graph_add_edge(&add_edge_req(
            "g15",
            json!({"from": "m", "to": "n", "weight": 1.0}),
        ))
        .expect("add_edge 1.0");
    let _ = executor
        .execute_graph_add_edge(&add_edge_req(
            "g15",
            json!({"from": "m", "to": "n", "weight": 2.5}),
        ))
        .expect("add_edge 2.5");

    let resp = executor
        .execute_graph_query_edge(&query_edge_req("g15", json!({"from": "m", "to": "n"})))
        .expect("query");

    let ew = resp.data[0]["estimated_weight"]
        .as_u64()
        .expect("estimated_weight");
    assert!(
        ew > 0,
        "两次 add_edge 后 estimated_weight 应为正值，实际：{}",
        ew
    );
}
