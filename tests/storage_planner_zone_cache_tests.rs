use dashmap::DashMap;
use pks_db::cache::PlanCache;
use pks_db::entity::{EntityDef, graph::RelationGraph};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::planner::planner_core::QueryPlanner;
use pks_db::storage::region::RegionManager;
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

fn make_request(op: DsqpOperation, table: &str, filters: HashMap<String, Value>) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// 9. Zone Map 裁剪优化 — 有 RegionManager 但无 filters 时返回所有 region
#[test]
fn test_zone_map_no_filters_returns_all_regions() {
    let planner = make_planner();
    let mgr = RegionManager::with_config(100, 64);
    mgr.seal_and_rotate();
    let stats = vec![pks_db::storage::region::StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), json!(20))]),
        field_max: HashMap::from([("age".into(), json!(40))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    let req = make_request(DsqpOperation::Select, "users", HashMap::new());
    let plan = planner.plan(&req, Some(&mgr));
    assert_eq!(plan.candidate_regions.len(), 2);
    assert!(plan.candidate_regions.contains(&0));
    assert!(plan.candidate_regions.contains(&1));
}

// 10. Zone Map 裁剪优化 — 多条件组合裁剪
#[test]
fn test_zone_map_multi_condition_intersection() {
    let planner = make_planner();
    let mgr = RegionManager::with_config(100, 64);
    mgr.seal_and_rotate();
    let stats = vec![pks_db::storage::region::StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), json!(20)), ("score".into(), json!(50))]),
        field_max: HashMap::from([("age".into(), json!(40)), ("score".into(), json!(80))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({"age": {"$gt": 30}, "score": {"$gt": 90}}),
        )]),
    );
    let plan = planner.plan(&req, Some(&mgr));
    assert!(!plan.candidate_regions.contains(&0));
}

// 11. Plan Cache 缓存命中
#[test]
fn test_plan_cache_hit() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice"}))]),
    );
    let plan1 = planner.plan(&req, None);
    let cached = planner.cached_plan(&req);
    assert!(cached.is_some());
    assert_eq!(cached.unwrap().fingerprint, plan1.fingerprint);
}

// 12. Plan Cache 缓存未命中 — 不同查询模式
#[test]
fn test_plan_cache_miss() {
    let planner = make_planner();
    let req1 = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice"}))]),
    );
    let req2 = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"age": 25}))]),
    );
    let plan1 = planner.plan(&req1, None);
    let cached2 = planner.cached_plan(&req2);
    assert!(cached2.is_none());
    let cached1 = planner.cached_plan(&req1);
    assert!(cached1.is_some());
    assert_eq!(cached1.unwrap().fingerprint, plan1.fingerprint);
}

// 13. Plan Cache 不同操作类型产生不同指纹
#[test]
fn test_plan_cache_different_operations() {
    let planner = make_planner();
    let select_req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );
    let insert_req = make_request(
        DsqpOperation::Insert,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );
    let plan_sel = planner.plan(&select_req, None);
    let plan_ins = planner.plan(&insert_req, None);
    assert_ne!(plan_sel.fingerprint, plan_ins.fingerprint);
}

// 14. Zone Map 裁剪 — 基本裁剪验证
#[test]
fn test_zone_map_pruning() {
    let planner = make_planner();
    let mgr = RegionManager::with_config(100, 64);
    mgr.seal_and_rotate();
    let stats = vec![pks_db::storage::region::StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), json!(20))]),
        field_max: HashMap::from([("age".into(), json!(40))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"age": {"$gt": 50}}))]),
    );
    let plan = planner.plan(&req, Some(&mgr));
    assert!(!plan.candidate_regions.contains(&0));
}
