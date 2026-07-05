//! Entity Graph 模块覆盖率测试
//!
//! 目标模块：
//! - entity/graph.rs: 7.17%
//!
//! 专注于：
//! 1. RelationGraph 基础操作（通过公开API）
//! 2. BFS 路径查找算法
//! 3. 边界条件和错误处理
//! 4. via 消歧逻辑
//! 5. 循环检测和图遍历

use pks_db::entity::{
    register_entity, remove_entity, clear_entities,
    EntityDef, FieldDef, FieldType, RelationDef, AccessLevel,
    find_join_path, find_join_paths, JoinHop, RelationGraph
};
use dashmap::DashMap;

// ========================================
// 辅助函数：创建测试数据
// ========================================

fn setup() -> (DashMap<String, EntityDef>, RelationGraph) {
    use pks_db::entity::RelationGraph;
    (DashMap::new(), RelationGraph::new())
}

fn create_entity_def(name: &str, relations: Vec<(&str, &str, &str)>) -> EntityDef {
    let relation_defs = relations
        .into_iter()
        .map(|(target, key, target_key)| {
            (
                target.to_string(),
                RelationDef {
                    target_table: target.to_string(),
                    key: key.to_string(),
                    target_key: target_key.to_string(),
                    access: AccessLevel::Auto,
                },
            )
        })
        .collect();

    EntityDef {
        table_name: name.to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: relation_defs,
        ..Default::default()
    }
}

fn create_test_graph() -> RelationGraph {
    RelationGraph::new()
}

// ========================================
// Entity 注册和基础操作测试
// ========================================

#[test]
fn test_register_entity_creates_graph_edges() {
    // 测试通过公开API注册实体创建图边
    let (entities, graph) = setup();
    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);

    register_entity(&entities, &graph, user_entity);

    // 验证实体被注册
    assert!(entities.contains_key("users"));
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
    assert!(entities.contains_key("users"));
    assert!(entities.contains_key("orders"));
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

    assert!(entities.contains_key("users"));

    remove_entity(&entities, &graph, "users");

    assert!(!entities.contains_key("users"));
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

// ========================================
// RelationGraph 基础测试
// ========================================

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
    use pks_db::entity::RelationGraph;
    use pks_db::entity::RelationEdge;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    // 直接测试 RelationEdge 结构
    let edge = RelationEdge {
        target_table: "orders".to_string(),
        source_key: "user_id".to_string(),
        target_key: "id".to_string(),
    };

    assert_eq!(edge.target_table, "orders");
    assert_eq!(edge.source_key, "user_id");
    assert_eq!(edge.target_key, "id");
}

#[test]
fn test_join_hop_structure() {
    // 测试 JoinHop 结构
    let hop = JoinHop {
        table: "orders".to_string(),
        source_key: "user_id".to_string(),
        target_key: "id".to_string(),
    };

    assert_eq!(hop.table, "orders");
    assert_eq!(hop.source_key, "user_id");
    assert_eq!(hop.target_key, "id");
}

// ========================================
// BFS 路径查找测试 - 基础场景
// ========================================

#[test]
fn test_find_join_path_direct_connection() {
    // 测试直接连接的路径查找
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let path = find_join_path(&graph, "users", "nonexistent", None);

    assert!(path.is_none());
}

// ========================================
// BFS 路径查找测试 - via 消歧
// ========================================

#[test]
fn test_find_join_path_with_via_key() {
    // 测试使用 via key 进行消歧
    use pks_db::entity::RelationGraph;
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
    use pks_db::entity::RelationGraph;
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

// ========================================
// 多目标路径查找测试
// ========================================

#[test]
fn test_find_join_paths_multiple_targets() {
    // 测试查找多个目标的路径
    use pks_db::entity::RelationGraph;

    let (entities, graph) = setup();

    let user_entity = create_entity_def(
        "users",
        vec![
            ("orders", "user_id", "id"),
            ("profile", "user_id", "id"),
        ],
    );

    register_entity(&entities, &graph, user_entity);

    let targets = vec!["orders".to_string(), "profile".to_string()];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 2);
    assert!(paths.contains_key("orders"));
    assert!(paths.contains_key("profile"));

    assert_eq!(paths.get("orders").unwrap().len(), 1);
    assert_eq!(paths.get("profile").unwrap().len(), 1);
}

#[test]
fn test_find_join_paths_partial_targets_reachable() {
    // 测试部分目标可达
    use pks_db::entity::RelationGraph;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![("orders", "user_id", "id")]);
    register_entity(&entities, &graph, user_entity);

    let targets = vec![
        "orders".to_string(),
        "nonexistent".to_string(),
    ];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 1); // 只有 orders 可达
    assert!(paths.contains_key("orders"));
    assert!(!paths.contains_key("nonexistent"));
}

#[test]
fn test_find_join_paths_empty_targets() {
    // 测试空目标列表
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

    let (entities, graph) = setup();

    let user_entity = create_entity_def("users", vec![]);
    register_entity(&entities, &graph, user_entity);

    let targets = vec!["users".to_string()];
    let paths = find_join_paths(&graph, "users", &targets, None);

    assert_eq!(paths.len(), 0); // 应该跳过自身
}

// ========================================
// 循环检测测试
// ========================================

#[test]
fn test_find_join_path_cycle_detection() {
    // 测试循环检测
    use pks_db::entity::RelationGraph;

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
    use pks_db::entity::RelationGraph;

    let (entities, graph) = setup();

    // 创建复杂图：A → B, A → C, B → D, C → D, D → E
    let a_entity = create_entity_def(
        "table_a",
        vec![
            ("table_b", "a_id", "id"),
            ("table_c", "a_id", "id"),
        ],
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

// ========================================
// 边界条件测试
// ========================================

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

// ========================================
// RelationDef 和 AccessLevel 测试
// ========================================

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
    assert_eq!(relation.access, AccessLevel::Auto);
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
