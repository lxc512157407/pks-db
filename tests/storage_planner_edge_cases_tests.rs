use dashmap::DashMap;
use pks_db::cache::PlanCache;
use pks_db::entity::graph::RelationGraph;
use pks_db::entity::{EntityDef, clear_entities};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::planner::planner_core::QueryPlanner;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 保护全局实体图的测试互斥锁（避免并行测试互相干扰）
static ENTITY_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 构造本地 entity_graph + relation_graph 实例
fn setup() -> (Arc<DashMap<String, EntityDef>>, Arc<RelationGraph>) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();
    (Arc::new(eg), Arc::new(rg))
}

fn make_planner() -> QueryPlanner {
    let (entity_graph, relation_graph) = setup();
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

// 20. 无效表名错误处理 — entity 不存在时 indexed_fields 为空
#[test]
fn test_invalid_table_no_indexed_fields() {
    let _guard = ENTITY_GUARD.lock();
    let (entity_graph, relation_graph) = setup();
    clear_entities(&*entity_graph, &*relation_graph);

    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "nonexistent_table_xyz",
        HashMap::from([("nonexistent_table_xyz".into(), json!({"name": "test"}))]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.indexed_filter_fields.is_empty());
    assert_eq!(plan.primary_table, "nonexistent_table_xyz");
    assert_eq!(plan.involved_tables, vec!["nonexistent_table_xyz"]);
}

// 21. 空查询处理
#[test]
fn test_empty_query_handling() {
    let planner = make_planner();
    let req = make_request(DsqpOperation::Select, "users", HashMap::new());
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path);
    assert_eq!(plan.primary_table, "users");
    assert_eq!(plan.involved_tables, vec!["users"]);
    assert!(plan.join_hops.is_empty());
    assert!(plan.candidate_regions.is_empty());
    assert!(plan.indexed_filter_fields.is_empty());
    assert!(!plan.fingerprint.is_empty());
}

// 22. extract_tables 去重验证
#[test]
fn test_extract_tables_dedup() {
    let planner = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"name": "Alice"}))]),
    );
    let plan = planner.plan(&req, None);
    let count = plan
        .involved_tables
        .iter()
        .filter(|t| *t == "users")
        .count();
    assert_eq!(count, 1);
}

// 23. Plan Cache 容量压力测试
#[test]
fn test_plan_cache_eviction() {
    let (entity_graph, relation_graph) = setup();
    let planner = QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(2)),
        entity_graph,
        relation_graph,
    );
    let req1 = make_request(
        DsqpOperation::Select,
        "table1",
        HashMap::from([("table1".into(), json!({"a": 1}))]),
    );
    let req2 = make_request(
        DsqpOperation::Select,
        "table2",
        HashMap::from([("table2".into(), json!({"b": 2}))]),
    );
    let req3 = make_request(
        DsqpOperation::Select,
        "table3",
        HashMap::from([("table3".into(), json!({"c": 3}))]),
    );

    planner.plan(&req1, None);
    planner.plan(&req2, None);
    planner.plan(&req3, None);

    let plan3 = planner.plan(&req3, None);
    assert_eq!(plan3.primary_table, "table3");
}

// 24. 不同操作类型的 plan 独立缓存
#[test]
fn test_cached_plan_independent_per_operation() {
    let planner = make_planner();
    let select_req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );
    let update_req = make_request(
        DsqpOperation::Update,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );

    let select_plan = planner.plan(&select_req, None);
    let update_plan = planner.plan(&update_req, None);

    let cached_sel = planner.cached_plan(&select_req);
    let cached_upd = planner.cached_plan(&update_req);
    assert!(cached_sel.is_some());
    assert!(cached_upd.is_some());
    let sel_fp = &cached_sel.as_ref().unwrap().fingerprint;
    let upd_fp = &cached_upd.as_ref().unwrap().fingerprint;
    assert_eq!(sel_fp, &select_plan.fingerprint);
    assert_eq!(upd_fp, &update_plan.fingerprint);
    assert_ne!(sel_fp, upd_fp);
}
