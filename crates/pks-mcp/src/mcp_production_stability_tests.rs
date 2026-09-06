//! 生产级稳定性攻击测试
//!
//! 覆盖"深度猎杀清单 V2.0"中的关键 Bug：
//! - Bug 4: 高基数 GROUP BY 内存炸弹
//! - Bug 8: IN 子句元素爆炸
//! - Bug 7: 时间戳/边界值安全
//! - GROUP BY 正常场景不受影响
//! - $in 正常场景不受影响

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
// plan34 后 parse_filter 真身在 pks_common::protocol_types::filter（本 crate
// protocol 门面只导出 FilterOp/filter 子模块——plan35 复核补 import 修正）
use crate::protocol::FilterOp;
use pks_common::protocol_types::parse_filter;
use serde_json::{Value, json};

fn make_server_with_data(n: usize) -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "bench".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "category".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                indexed: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "amount".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let srv = McpServer::new(db);
    let categories = ["food", "tech", "books", "clothes"];
    let batch: Vec<Value> = (0..n)
        .map(|i| json!({"id": i, "category": categories[i % 4], "amount": (i as i64) * 10}))
        .collect();
    let _ = srv.call_dsqp(&json!({"operation": "insert", "table": "bench", "data": batch}));
    srv
}

// ═══════════════════════════════════════════════════════════════════════
//  Bug 4: GROUP BY 内存炸弹防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn group_by_normal_cardinality_succeeds() {
    // 正常 GROUP BY（4 个 category）应成功
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [{"func": "count"}],
        "group_by": ["category"]
    }));
    assert!(result.is_ok(), "正常 GROUP BY 应成功");
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    let groups = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(groups, 4, "4 个 category 应产生 4 个分组");
}

#[test]
fn group_by_with_sum_aggregation() {
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [{"func": "sum", "field": "amount"}],
        "group_by": ["category"]
    }));
    assert!(result.is_ok(), "GROUP BY + SUM 应成功");
}

#[test]
fn group_by_unique_column_does_not_oom() {
    // 用 id（每行唯一）做 GROUP BY — 高基数但表小（100行）
    // 主要验证逻辑路径不 panic
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [{"func": "count"}],
        "group_by": ["id"]
    }));
    assert!(result.is_ok(), "高基数 GROUP BY 小表应成功");
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    let groups = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(groups, 100, "100 个唯一 id 应产生 100 个分组");
}

// ═══════════════════════════════════════════════════════════════════════
//  Bug 8: IN 子句元素爆炸防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn in_clause_normal_size_succeeds() {
    let srv = make_server_with_data(100);
    // 正常大小的 $in 列表应工作
    let ids: Vec<Value> = (0..10).map(|i| json!(i)).collect();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {"$in": ids}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    let count = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(count, 10, "$in 10 个 id 应返回 10 行");
}

#[test]
fn in_clause_excessive_size_degraded() {
    // 超过 10000 元素的 $in 应被降级为不匹配（而非 OOM）
    let ids: Vec<Value> = (0..15_000).map(|i| json!(i)).collect();
    // parse_filter 层面验证降级
    let filter_val = json!({"$in": ids});
    let op = parse_filter("id", &filter_val);
    // 超限应降级为 Eq(Null)（永不匹配）
    match op {
        FilterOp::Eq(ref v) if v.is_null() => { /* 正确：降级为不匹配 */ }
        FilterOp::In(ref arr) => panic!("超限 $in 不应保留数组，实际 {} 元素", arr.len()),
        other => panic!("超限 $in 应降级为 Eq(Null)，实际: {:?}", other),
    }
}

#[test]
fn in_clause_at_limit_succeeds() {
    // 刚好 10000 元素应正常工作（边界值）
    let ids: Vec<Value> = (0..10_000).map(|i| json!(-i)).collect(); // 负数避免与已有数据冲突
    let filter_val = json!({"$in": ids});
    let op = parse_filter("id", &filter_val);
    assert!(matches!(op, FilterOp::In(_)), "10000 元素 $in 应正常解析");
}

#[test]
fn nin_clause_excessive_size_degraded() {
    let ids: Vec<Value> = (0..15_000).map(|i| json!(i)).collect();
    let filter_val = json!({"$nin": ids});
    let op = parse_filter("id", &filter_val);
    match op {
        FilterOp::Eq(ref v) if v.is_null() => { /* 正确降级 */ }
        FilterOp::Nin(_arr) => panic!("超限 $nin 不应保留数组"),
        other => panic!("超限 $nin 应降级为 Eq(Null)，实际: {:?}", other),
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  Bug 7: 时间戳/数值边界安全
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn i64_max_as_filter_value_does_not_crash() {
    let srv = make_server_with_data(10);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {">=": i64::MAX}}
    }));
    assert!(result.is_ok(), "i64::MAX 作为过滤值不应崩溃");
}

#[test]
fn i64_min_as_filter_value_does_not_crash() {
    let srv = make_server_with_data(10);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {"<=": i64::MIN}}
    }));
    assert!(result.is_ok(), "i64::MIN 作为过滤值不应崩溃");
}

#[test]
fn zero_as_filter_value_correct() {
    let srv = make_server_with_data(100);
    // id >= 0 应匹配所有（id 从 0 开始）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {">=": 0}}
    }));
    assert!(result.is_ok());
}

#[test]
fn negative_number_filter_correct() {
    let srv = make_server_with_data(100);
    // id < 0 应返回 0 行（id 都是非负）
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "filters": {"id": {"<": 0}}
    }));
    assert!(result.is_ok());
    let parsed: Value = serde_json::from_str(&result.unwrap()).unwrap_or(json!({}));
    let count = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .map(|a| a.len())
        .unwrap_or(1);
    assert_eq!(count, 0, "id<0 应返回 0 行");
}

// ═══════════════════════════════════════════════════════════════════════
//  聚合 + HAVING 安全
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn aggregate_with_having_filter() {
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [{"func": "count", "alias": "cnt"}],
        "group_by": ["category"],
        "having": {"cnt": {">=": 25}}
    }));
    assert!(result.is_ok(), "HAVING 过滤应成功");
}

// ═══════════════════════════════════════════════════════════════════════
//  多聚合函数安全
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn multiple_aggregates_in_one_query() {
    let srv = make_server_with_data(100);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "bench",
        "aggregate": [
            {"func": "count"},
            {"func": "sum", "field": "amount"},
            {"func": "avg", "field": "amount"},
            {"func": "min", "field": "amount"},
            {"func": "max", "field": "amount"}
        ]
    }));
    assert!(result.is_ok(), "多聚合函数应成功");
}
