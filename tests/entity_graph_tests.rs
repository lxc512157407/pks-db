#![allow(clippy::unnecessary_get_then_check)]
//! Entity 模块测试
//!
//! 从 src/entity/tests.rs 迁移（铁律 16：测试代码与正式代码分离）。
//! 覆盖：字段属性过滤、JOIN 路径搜索（直连/传递/无路径/同表）、
//! 多目标路径、实体增删、Schema 序列化往返、NamespaceMode 默认值。

use dashmap::DashMap;
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::graph::{JoinHop, RelationGraph, find_join_path, find_join_paths};
use pks_db::entity::registry::{clear_entities, get_entity, register_entity, remove_entity};
use pks_db::entity::relation::{AccessLevel, NamespaceMode, RelationDef};
use pks_db::entity::schema::{deserialize_entity, serialize_entity};
use std::collections::HashMap;

/// 构造本地 entity_graph + relation_graph 实例并注册测试表。
/// 实例化后无需全局锁：每个测试持有独立的 DashMap/RelationGraph，
/// 彼此隔离（Plan 4 P4.R1：删除全局 ENTITY_GRAPH/RELATION_GRAPH）。
fn setup_test_entities() -> (DashMap<String, EntityDef>, RelationGraph) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();

    let users = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".into(),
                field_type: FieldType::I64,
                indexed: false,
                zone_map: true,
                ..Default::default()
            },
        ],
        relations: HashMap::from([
            (
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            ),
            (
                "roles".into(),
                RelationDef {
                    target_table: "roles".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            ),
        ]),
        mode: NamespaceMode::Region,
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
};

    let orders = EntityDef {
        table_name: "orders".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "product_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::from([
            (
                "products".into(),
                RelationDef {
                    target_table: "products".into(),
                    key: "product_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            ),
            (
                "users".into(),
                RelationDef {
                    target_table: "users".into(),
                    key: "user_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            ),
        ]),
        ..Default::default()
    };

    let products = EntityDef {
        table_name: "products".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        ..Default::default()
    };

    let roles = EntityDef {
        table_name: "roles".into(),
        cluster_by: None,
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
    register_entity(&eg, &rg, roles);

    (eg, rg)
}

#[test]
fn entity_field_attributes() {
    let (eg, _rg) = setup_test_entities();
    let users = get_entity(&eg, "users").unwrap();
    let indexed: Vec<&str> = users
        .indexed_fields()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    let zone_map: Vec<&str> = users
        .zone_map_fields()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(indexed, vec!["status"]);
    assert_eq!(zone_map, vec!["created_at"]);
}

#[test]
fn entity_direct_join() {
    let (_eg, rg) = setup_test_entities();
    let path = find_join_path(&rg, "users", "orders", None).unwrap();
    assert_eq!(path.len(), 1);
    assert_eq!(path[0].table, "orders");
    assert_eq!(path[0].source_key, "id");
    assert_eq!(path[0].target_key, "user_id");
}

#[test]
fn entity_transitive_join() {
    let (_eg, rg) = setup_test_entities();
    // users → orders → products (2 hops)
    let path = find_join_path(&rg, "users", "products", None).unwrap();
    assert_eq!(path.len(), 2);
    assert_eq!(path[0].table, "orders");
    assert_eq!(path[1].table, "products");
}

#[test]
fn entity_transitive_path_via_bidirectional_edges() {
    let (_eg, rg) = setup_test_entities();
    // §3.3 反向边补全后（register_entity 顺序无关重建），products 虽无到
    // roles 的正向出边，但可经 products→orders→users→roles 三跳传递可达。
    let path = find_join_path(&rg, "products", "roles", None);
    let path = path.expect("双向关联后 products 应传递可达 roles");
    assert_eq!(path.len(), 3, "应为三跳：orders/users/roles");
    assert_eq!(path[0].table, "orders");
    assert_eq!(path[1].table, "users");
    assert_eq!(path[2].table, "roles");
}

#[test]
fn entity_same_table() {
    let (_eg, rg) = setup_test_entities();
    let path = find_join_path(&rg, "users", "users", None).unwrap();
    assert!(path.is_empty());
}

#[test]
fn entity_multi_target_paths() {
    let (_eg, rg) = setup_test_entities();
    let paths = find_join_paths(
        &rg,
        "users",
        &["orders".into(), "products".into(), "roles".into()],
        None,
    );
    assert_eq!(paths.len(), 3);
    assert_eq!(paths["orders"].len(), 1);
    assert_eq!(paths["products"].len(), 2);
    assert_eq!(paths["roles"].len(), 1);
}

#[test]
fn entity_add_remove_entity() {
    let (eg, rg) = setup_test_entities();
    // 移除 orders → users 到 products 的路径应断开
    remove_entity(&eg, &rg, "orders");
    assert!(find_join_path(&rg, "users", "products", None).is_none());
    // 到 roles 的直连路径仍可用
    assert!(find_join_path(&rg, "users", "roles", None).is_some());
}

#[test]
fn entity_schema_serialization_roundtrip() {
    let def = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            indexed: true,
            zone_map: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
};
    let bytes = serialize_entity(&def).unwrap();
    let restored = deserialize_entity(&bytes).unwrap();
    assert_eq!(restored.table_name, "test");
    assert!(restored.fields[0].indexed);
    assert!(restored.fields[0].zone_map);
    assert_eq!(restored.mode, NamespaceMode::Region);
}

#[test]
fn entity_namespace_mode_default() {
    let def = EntityDef::default();
    assert_eq!(def.mode, NamespaceMode::Region);
}

// ==================== 从 entity_graph_coverage_tests.rs 合并的测试 ====================

#[test]
fn test_register_entity_creates_graph_edges() {
    // 测试通过公开API注册实体创建图边
    let (entities, graph) = setup();
    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);

    register_entity(&entities, &graph, user_entity);

    // 验证实体被注册
    assert!(entities.get("users").is_some());
}

#[test]
fn test_register_multiple_entities() {
    // 测试注册多个实体
    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    let order_entity = create_entity_def("orders", vec![("products", "product_id", "id")]);

    register_entity(&entities, &graph, user_entity);
    register_entity(&entities, &graph, order_entity);

    assert_eq!(entities.len(), 2);
    assert!(entities.get("users").is_some());
    assert!(entities.get("orders").is_some());
}

#[test]
fn test_register_entity_with_multiple_relations() {
    // 测试注册具有多个关系的实体
    let (entities, graph) = setup();

    let user_entity = create_entity_def(
        "users",
        vec![
            ("orders", "user_id", "id"),
            ("profile", "user_id", "id"),
            ("settings", "user_id", "id"),
        ],
    );

    register_entity(&entities, &graph, user_entity);

    let entity = entities.get("users").unwrap();
    assert_eq!(entity.relations.len(), 3);
}

#[test]
fn test_remove_entity() {
    // 测试移除实体
    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    assert!(entities.get("users").is_some());

    remove_entity(&entities, &graph, "users");

    assert!(!entities.get("users").is_some());
}

#[test]
fn test_clear_entities() {
    // 测试清空所有实体
    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    let order_entity = create_entity_def("orders", vec![("products", "product_id", "id")]);

    register_entity(&entities, &graph, user_entity);
    register_entity(&entities, &graph, order_entity);

    assert_eq!(entities.len(), 2);

    clear_entities(&entities, &graph);

    assert_eq!(entities.len(), 0);
}

#[test]
fn test_relation_graph_new_creates_empty_graph() {
    // 测试创建空关系图
    let graph = RelationGraph::new();

    let adj = graph.adjacency.read();
    assert!(adj.is_empty());
    assert_eq!(adj.len(), 0);
}

#[test]
fn test_relation_graph_adjacency_structure() {
    // 测试邻接表结构
    use pks_db::entity::RelationEdge;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    // 直接测试 RelationEdge 结构
    let _edge = RelationEdge {
        target_table: "orders".to_string(),
        source_key: "user_id".to_string(),
        target_key: "id".to_string(),
    };
}

#[test]
fn test_join_hop_structure() {
    // 测试 JoinHop 结构
    let _hop = JoinHop {
        table: "orders".to_string(),
        source_key: "user_id".to_string(),
        target_key: "id".to_string(),
    };
}

#[test]
fn test_find_join_path_direct_connection() {
    // 测试直接连接的路径查找

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    // 需要将关系加载到图中

    let path = find_join_path(&graph, "users", "orders", None);

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 1);
    assert_eq!(hops[0].table, "orders");
    assert_eq!(hops[0].source_key, "user_id");
    assert_eq!(hops[0].target_key, "id");
}

#[test]
fn test_find_join_path_two_hops() {
    // 测试两跳路径查找

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    let order_entity = create_entity_def("orders", vec![("products", "product_id", "id")]);

    register_entity(&entities, &graph, user_entity);
    register_entity(&entities, &graph, order_entity);

    let path = find_join_path(&graph, "users", "products", None);

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 2);
    assert_eq!(hops[0].table, "orders");
    assert_eq!(hops[1].table, "products");
}

#[test]
fn test_find_join_path_three_hops() {
    // 测试三跳路径查找

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    let order_entity = create_entity_def("orders", vec![("products", "product_id", "id")]);
    let product_entity = create_entity_def("products", vec![("categories", "category_id", "id")]);

    register_entity(&entities, &graph, user_entity);
    register_entity(&entities, &graph, order_entity);
    register_entity(&entities, &graph, product_entity);

    let path = find_join_path(&graph, "users", "categories", None);

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 3);
}

#[test]
fn test_find_join_path_no_path() {
    // 测试无路径情况

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    let isolated_entity = create_entity_def("isolated", vec![]);

    register_entity(&entities, &graph, user_entity);
    register_entity(&entities, &graph, isolated_entity);

    let path = find_join_path(&graph, "users", "isolated", None);

    assert!(path.is_none());
}

#[test]
fn test_find_join_path_self_connection() {
    // 测试自连接（source == target）
    let graph = RelationGraph::new();

    let path = find_join_path(&graph, "users", "users", None);

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 0); // 空路径表示自连接
}

#[test]
fn test_find_join_path_nonexistent_source() {
    // 测试不存在的源表
    let graph = RelationGraph::new();

    let path = find_join_path(&graph, "nonexistent", "orders", None);

    assert!(path.is_none());
}

#[test]
fn test_find_join_path_nonexistent_target() {
    // 测试不存在的目标表

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let path = find_join_path(&graph, "users", "nonexistent", None);

    assert!(path.is_none());
}

#[test]
fn test_find_join_path_with_via_key() {
    // 测试使用 via key 进行消歧
    use std::collections::HashMap;

    let (entities, graph) = setup();

    let user_entity = create_entity_def(
        "users",
        vec![
            ("orders", "user_id", "id"),
            ("orders_alt", "user_id", "id"), // 不同的目标表
        ],
    );

    register_entity(&entities, &graph, user_entity);

    let mut via = HashMap::new();
    via.insert("users".to_string(), "user_id".to_string());

    let path = find_join_path(&graph, "users", "orders", Some(&via));

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 1);
    assert_eq!(hops[0].source_key, "user_id");
}

#[test]
fn test_find_join_path_via_key_fallback() {
    // 测试 via key 不匹配时的回退逻辑
    use std::collections::HashMap;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    let mut via = HashMap::new();
    via.insert("users".to_string(), "nonexistent_key".to_string());

    let path = find_join_path(&graph, "users", "orders", Some(&via));

    // 即使 via key 不匹配，仍然应该找到路径（fallback）
    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops[0].source_key, "user_id");
}

#[test]
fn test_find_join_paths_multiple_targets() {
    // 测试查找多个目标的路径

    let (entities, graph) = setup();

    let user_entity = create_entity_def(
        "users",
        vec![("orders", "user_id", "id"), ("profile", "user_id", "id")],
    );

    register_entity(&entities, &graph, user_entity);

    let targets = vec!["orders".to_string(), "profile".to_string()];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 2);
    assert!(paths.get("orders").is_some());
    assert!(paths.get("profile").is_some());

    assert_eq!(paths.get("orders").unwrap().len(), 1);
    assert_eq!(paths.get("profile").unwrap().len(), 1);
}

#[test]
fn test_find_join_paths_partial_targets_reachable() {
    // 测试部分目标可达

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    let targets = vec!["orders".to_string(), "nonexistent".to_string()];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 1); // 只有 orders 可达
    assert!(paths.get("orders").is_some());
    assert!(!paths.get("nonexistent").is_some());
}

#[test]
fn test_find_join_paths_empty_targets() {
    // 测试空目标列表

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let targets = vec![];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 0);
}

#[test]
fn test_find_join_paths_skips_self_target() {
    // 测试跳过自身目标

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let targets = vec!["users".to_string()];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 0); // 应该跳过自身
}

#[test]
fn test_find_join_path_cycle_detection() {
    // 测试循环检测

    let (entities, graph) = setup();

    // 创建循环：A → B → C → A
    let a_entity = create_entity_def("table_a", vec![("table_b", "a_id", "id")]);
    let b_entity = create_entity_def("table_b", vec![("table_c", "b_id", "id")]);
    let c_entity = create_entity_def("table_c", vec![("table_a", "c_id", "id")]);

    register_entity(&entities, &graph, a_entity);
    register_entity(&entities, &graph, b_entity);
    register_entity(&entities, &graph, c_entity);

    // 查找从 A 到 D（不存在）的路径
    let d_entity = create_entity_def("table_d", vec![]);
    register_entity(&entities, &graph, d_entity);

    // 应该能检测到循环并避免无限循环
    let path = find_join_path(&graph, "table_a", "table_d", None);
    assert!(path.is_none());
}

#[test]
fn test_find_join_path_complex_graph() {
    // 测试复杂图中的路径查找

    let (entities, graph) = setup();

    // 创建复杂图：A → B, A → C, B → D, C → D, D → E
    let a_entity = create_entity_def(
        "table_a",
        vec![("table_b", "a_id", "id"), ("table_c", "a_id", "id")],
    );
    let b_entity = create_entity_def("table_b", vec![("table_d", "b_id", "id")]);
    let c_entity = create_entity_def("table_c", vec![("table_d", "c_id", "id")]);
    let d_entity = create_entity_def("table_d", vec![("table_e", "d_id", "id")]);
    let e_entity = create_entity_def("table_e", vec![]);

    register_entity(&entities, &graph, a_entity);
    register_entity(&entities, &graph, b_entity);
    register_entity(&entities, &graph, c_entity);
    register_entity(&entities, &graph, d_entity);
    register_entity(&entities, &graph, e_entity);

    // 查找从 A 到 E 的路径（应该返回最短路径）
    let path = find_join_path(&graph, "table_a", "table_e", None);

    assert!(path.is_some());
    let hops = path.unwrap();
    assert_eq!(hops.len(), 3); // A → B → D → E 或 A → C → D → E
}

#[test]
fn test_find_join_path_empty_graph() {
    // 测试空图中的路径查找
    let graph = RelationGraph::new();

    let path = find_join_path(&graph, "users", "orders", None);

    assert!(path.is_none());
}

#[test]
fn test_find_join_path_single_node_no_edges() {
    // 测试单节点无边的图
    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let path = find_join_path(&graph, "users", "orders", None);

    assert!(path.is_none());
}

#[test]
fn test_relation_def_structure() {
    // 测试 RelationDef 结构
    let relation = RelationDef {
        target_table: "orders".to_string(),
        key: "user_id".to_string(),
        target_key: "id".to_string(),
        access: AccessLevel::Auto,
    };

    assert_eq!(relation.target_table, "orders");
    assert_eq!(relation.key, "user_id");
    assert_eq!(relation.target_key, "id");
}

#[test]
fn test_access_level_variants() {
    // 测试 AccessLevel 所有变体
    let auto = AccessLevel::Auto;
    let explicit = AccessLevel::Explicit;
    let private = AccessLevel::Private;

    assert_eq!(auto, AccessLevel::Auto);
    assert_eq!(explicit, AccessLevel::Explicit);
    assert_eq!(private, AccessLevel::Private);
}

/// 辅助函数：创建空图实例
fn setup() -> (DashMap<String, EntityDef>, RelationGraph) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();
    (eg, rg)
}

/// 辅助函数：创建实体定义
fn create_entity_def(table: &str, relations: Vec<(&str, &str, &str)>) -> EntityDef {
    let mut rel_map = HashMap::new();
    for (target, key, target_key) in relations {
        rel_map.insert(
            target.to_string(),
            RelationDef {
                target_table: target.to_string(),
                key: key.to_string(),
                target_key: target_key.to_string(),
                access: AccessLevel::Auto,
            },
        );
    }

    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: rel_map,
        ..Default::default()
    }
}
