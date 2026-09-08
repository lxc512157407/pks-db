use super::planner_core::QueryPlanner;
use crate::cache::PlanCache;
use crate::entity::FieldType;
use crate::entity::{
    AccessLevel, EntityDef, FieldDef, RelationDef, RelationGraph, register_entity,
};
use crate::protocol::{DsqpOperation, DsqpRequest};
use dashmap::DashMap;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

// STATIC_OK: 测试串行锁
static ENTITY_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 创建带本地 entity_graph / relation_graph 的 planner（Plan 4 P4.R1：实例隔离）。
///
/// 返回 (planner, entity_graph, relation_graph)，调用方通过 Arc clone 注册实体。
fn make_planner() -> (
    QueryPlanner,
    Arc<DashMap<String, EntityDef>>,
    Arc<RelationGraph>,
) {
    let eg: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rg: Arc<RelationGraph> = Arc::new(RelationGraph::new());
    let planner = QueryPlanner::new(
        Arc::new(PlanCache::<Value>::new(100)),
        Arc::clone(&eg),
        Arc::clone(&rg),
    );
    (planner, eg, rg)
}

fn make_request(op: DsqpOperation, table: &str, filters: HashMap<String, Value>) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// 15. BFS JOIN 路径推导 — 需要注册实体关系
#[test]
fn test_bfs_join_path_derivation() {
    let _guard = ENTITY_GUARD.lock();
    let (planner, eg, rg) = make_planner();

    let users = EntityDef {
        table_name: "users".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::from([(
            "orders".into(),
            RelationDef {
                target_table: "orders".into(),
                key: "id".into(),
                target_key: "user_id".into(),
                access: AccessLevel::Auto,
            },
        )]),
        ..Default::default()
    };

    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        ..Default::default()
    };

    register_entity(&eg, &rg, users);
    register_entity(&eg, &rg, orders);

    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([
            ("users".into(), json!({"name": "Alice"})),
            ("orders".into(), json!({"status": "pending"})),
        ]),
    );
    let plan = planner.plan(&req, None);
    assert_eq!(plan.involved_tables.len(), 2);
    assert!(!plan.join_hops.is_empty());
    let hop = &plan.join_hops[0];
    assert_eq!(hop.to_table, "orders");
    assert_eq!(hop.source_key, "id");
    assert_eq!(hop.target_key, "user_id");
}

// 16. 多表 JOIN 查询规划 — 三表链式关联
#[test]
fn test_multi_table_join_planning() {
    let _guard = ENTITY_GUARD.lock();
    let (planner, eg, rg) = make_planner();

    let users = EntityDef {
        table_name: "users".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::from([(
            "orders".into(),
            RelationDef {
                target_table: "orders".into(),
                key: "id".into(),
                target_key: "user_id".into(),
                access: AccessLevel::Auto,
            },
        )]),
        ..Default::default()
    };

    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::from([(
            "products".into(),
            RelationDef {
                target_table: "products".into(),
                key: "id".into(),
                target_key: "order_id".into(),
                access: AccessLevel::Auto,
            },
        )]),
        ..Default::default()
    };

    let products = EntityDef {
        table_name: "products".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        ..Default::default()
    };

    register_entity(&eg, &rg, users);
    register_entity(&eg, &rg, orders);
    register_entity(&eg, &rg, products);

    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([
            ("users".into(), json!({"name": "Alice"})),
            ("orders".into(), json!({"amount": {"$gt": 100}})),
            ("products".into(), json!({"category": "electronics"})),
        ]),
    );
    let plan = planner.plan(&req, None);
    assert!(!plan.fast_path);
    assert_eq!(plan.involved_tables.len(), 3);
    assert!(plan.involved_tables.contains(&"users".to_string()));
    assert!(plan.involved_tables.contains(&"orders".to_string()));
    assert!(plan.involved_tables.contains(&"products".to_string()));
    assert_eq!(plan.join_hops.len(), 3);
}

// 17. 复杂 filters 组合 — 混合等值和比较运算符
#[test]
fn test_complex_filters_combination() {
    let (planner, _eg, _rg) = make_planner();
    let req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([(
            "users".into(),
            json!({
                "name": "Alice",
                "age": {"$gte": 18, "$lte": 65},
                "status": "active",
                "score": {"$gt": 80}
            }),
        )]),
    );
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path);
    assert_eq!(plan.involved_tables, vec!["users"]);
}

// 18. sort + limit 处理
#[test]
fn test_sort_and_limit_handling() {
    let (planner, _eg, _rg) = make_planner();
    let mut req = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"age": {"$gt": 18}}))]),
    );
    req.pagination = Some(crate::protocol::Pagination {
        limit: 20,
        offset: 10,
    });
    req.order_by = vec![crate::protocol::OrderBy {
        field: "age".into(),
        direction: crate::protocol::SortDirection::Desc,
            nulls_first: None,
    }];
    let plan = planner.plan(&req, None);
    assert!(plan.fast_path);
    assert_eq!(plan.primary_table, "users");
}

// 19. project 投影处理 — fields 影响 fingerprint
#[test]
fn test_project_fields_handling() {
    let (planner, _eg, _rg) = make_planner();
    let mut req1 = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );
    req1.fields = HashMap::from([("users".into(), vec!["name".into(), "age".into()])]);

    let mut req2 = make_request(
        DsqpOperation::Select,
        "users",
        HashMap::from([("users".into(), json!({"id": 1}))]),
    );
    req2.fields = HashMap::from([("users".into(), vec!["email".into()])]);

    let plan1 = planner.plan(&req1, None);
    let plan2 = planner.plan(&req2, None);
    assert_ne!(plan1.fingerprint, plan2.fingerprint);
}
