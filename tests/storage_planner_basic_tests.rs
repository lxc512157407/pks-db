use dashmap::DashMap;
use pks_db::cache::PlanCache;
use pks_db::entity::EntityDef;
use pks_db::entity::graph::RelationGraph;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::planner::planner_core::QueryPlanner;
use pks_db::storage::planner::types::QueryPlan;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

fn make_planner() -> QueryPlanner {
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let relation_graph: Arc<RelationGraph> = Arc::new(RelationGraph::new());
    QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(100)),
        entity_graph,
        relation_graph,
    )
}

fn make_planner_with_cache(cache: Arc<PlanCache<Value>>) -> QueryPlanner {
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let relation_graph: Arc<RelationGraph> = Arc::new(RelationGraph::new());
    QueryPlanner::new(cache, entity_graph, relation_graph)
}

fn make_request(op: DsqpOperation, table: &str, filters: HashMap<String, Value>) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// 1. QueryPlanner::new() 初始化
#[test]
fn test_query_planner_new() {
    let cache = Arc::new(PlanCache::<Value>::new(64));
    let planner = make_planner_with_cache(cache);
    let req = make_request(DsqpOperation::Select, "users", HashMap::new());
    let cached = planner.cached_plan(&req);
    assert!(cached.is_none());
}

// 2. plan() 快速路径路由 — 单表 + 比较运算符仍走 fast path
#[test]
fn test_fast_path_with_comparison_operators() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"age": {"$gt": 18}, "score": {"$lte": 100}}),
        )]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path);
    assert_eq!(plan.involved_tables, vec!["users"]);
    assert_eq!(plan.primary_table, "users");
    assert!(plan.join_hops.is_empty());
}

// 3. plan() 慢速路径路由 — filters 中含 $or
#[test]
fn test_slow_path_with_dollar_or() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("$or".into(), json!({"users": {"age": 25}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path);
}

// 4. plan() 慢速路径路由 — filters 中含 $and
#[test]
fn test_slow_path_with_dollar_and() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("$and".into(), json!({"users": {"name": "Bob"}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path);
}

// 5. plan() 慢速路径路由 — filters 中含 $not
#[test]
fn test_slow_path_with_dollar_not() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("$not".into(), json!({"users": {"status": "banned"}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path);
}

// 6. Zone Map 裁剪优化 — 无 RegionManager 时 candidate_regions 为空
#[test]
fn test_zone_map_no_region_manager() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"age": {"$gt": 30}}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.candidate_regions.is_empty());
}

// 7. 快速路径 — 单表等值查询
#[test]
fn test_fast_path_single_table_equality() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path);
    assert_eq!(plan.involved_tables, vec!["users"]);
}

// 8. 慢速路径 — 多表查询
#[test]
fn test_slow_path_multi_table() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([
            ("users".into(), json!({"name": "Alice"})),
            ("orders".into(), json!({"amount": {"$gt": 100}})),
        ]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path);
    assert!(plan.involved_tables.contains(&"users".to_string()));
    assert!(plan.involved_tables.contains(&"orders".to_string()));
}
