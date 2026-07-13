//! Planner 回归测试 — 锁定逗号分隔多表提取 + 缓存键 query_text 修复
//!
//! Bug 3（已修复）：extract_tables_from_sql 把逗号当分隔符切掉，
//! `FROM users, orders` 只提取到 users，orders 漏掉 → JOIN 路径推导缺表。
//! Bug 4（已修复）：缓存键 fingerprint 漏 query_text，不同 SQL 的请求
//! 共享缓存键，cached_plan 返回错误计划。

use std::sync::Arc;

use dashmap::DashMap;
use serde_json::Value;

use pks_db::cache::PlanCache;
use pks_db::entity::graph::RelationGraph;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::planner::planner_core::QueryPlanner;

fn make_planner() -> QueryPlanner {
    QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(64)),
        Arc::new(DashMap::new()),
        Arc::new(RelationGraph::new()),
    )
}

fn select_req_with_query(table: &str, query_text: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        query_text: Some(query_text.to_string()),
        ..Default::default()
    }
}

// ==================== Bug 3: 逗号分隔多表提取 ====================

/// `FROM users, orders` 必须提取两张表（旧实现漏掉 orders）。
#[test]
fn comma_separated_tables_both_extracted() {
    let planner = make_planner();
    let req = select_req_with_query("users", "SELECT * FROM users, orders");
    let plan = planner.plan(&req, None);
    assert!(
        plan.involved_tables.iter().any(|t| t == "users"),
        "应提取 users: {:?}",
        plan.involved_tables
    );
    assert!(
        plan.involved_tables.iter().any(|t| t == "orders"),
        "应提取 orders（修复前会被漏掉）: {:?}",
        plan.involved_tables
    );
}

/// 三张逗号分隔表都应提取。
#[test]
fn comma_separated_three_tables_all_extracted() {
    let planner = make_planner();
    let req = select_req_with_query("a", "SELECT * FROM a, b, c");
    let plan = planner.plan(&req, None);
    for t in &["a", "b", "c"] {
        assert!(
            plan.involved_tables.iter().any(|x| x == t),
            "应提取 {}: {:?}",
            t,
            plan.involved_tables
        );
    }
}

/// `JOIN a, b` 逗号分隔也应提取（不只 FROM）。
#[test]
fn join_comma_separated_tables_extracted() {
    let planner = make_planner();
    let req = select_req_with_query("users", "SELECT * FROM users JOIN orders, products");
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.iter().any(|t| t == "users"));
    assert!(plan.involved_tables.iter().any(|t| t == "orders"));
    assert!(plan.involved_tables.iter().any(|t| t == "products"));
}

/// 单表 FROM 不受影响。
#[test]
fn single_table_from_still_works() {
    let planner = make_planner();
    let req = select_req_with_query("users", "SELECT * FROM users WHERE id = 1");
    let plan = planner.plan(&req, None);
    assert!(plan.involved_tables.iter().any(|t| t == "users"));
}

// ==================== Bug 4: 缓存键纳入 query_text ====================

/// 两个 query_text 不同、其他字段相同的请求，cached_plan 不应混淆。
#[test]
fn different_query_text_not_share_cache() {
    let planner = make_planner();

    let req_a = select_req_with_query("users", "SELECT * FROM users, orders");
    let req_b = select_req_with_query("users", "SELECT * FROM users, products");

    // 写入两个计划
    let plan_a = planner.plan(&req_a, None);
    let plan_b = planner.plan(&req_b, None);

    // 修复前：两者缓存键相同，后写入的覆盖前者
    // 修复后：缓存键含 query_text，各自独立
    let cached_a = planner.cached_plan(&req_a).expect("A 缓存应命中");
    let cached_b = planner.cached_plan(&req_b).expect("B 缓存应命中");

    // A 的缓存计划必须含 orders，不含 products
    assert!(
        cached_a.involved_tables.iter().any(|t| t == "orders"),
        "A 的缓存计划应含 orders: {:?}",
        cached_a.involved_tables
    );
    assert!(
        !cached_a.involved_tables.iter().any(|t| t == "products"),
        "A 的缓存计划不应含 products（缓存污染）: {:?}",
        cached_a.involved_tables
    );
    // B 的缓存计划必须含 products
    assert!(
        cached_b.involved_tables.iter().any(|t| t == "products"),
        "B 的缓存计划应含 products: {:?}",
        cached_b.involved_tables
    );

    // 计划本身正确性（与直接 plan 一致）
    assert_eq!(plan_a.involved_tables, cached_a.involved_tables);
    assert_eq!(plan_b.involved_tables, cached_b.involved_tables);
}

/// 无 query_text 的请求仍能正常缓存（向后兼容）。
#[test]
fn no_query_text_caches_normally() {
    let planner = make_planner();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        query_text: None,
        ..Default::default()
    };
    planner.plan(&req, None);
    assert!(
        planner.cached_plan(&req).is_some(),
        "无 query_text 也应缓存"
    );
}
