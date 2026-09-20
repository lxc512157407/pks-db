/// entity/registry.rs 覆盖率驱动测试
/// 测试目标：
/// - register_entity: 插入 entity_graph + relation_graph 更新
/// - get_entity: hit/miss 分支
/// - remove_entity: 移除 entity + relation cleanup
/// - clear_entities: 清空两者
/// - list_entities: 列出所有表名
use dashmap::DashMap;
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::graph::RelationGraph;
use pks_db::entity::registry::{
    clear_entities, get_entity, list_entities, register_entity, remove_entity,
};

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

fn make_graph() -> (DashMap<String, EntityDef>, RelationGraph) {
    (DashMap::new(), RelationGraph::new())
}

fn make_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        relations: std::collections::HashMap::new(),
        ..Default::default()
    }
}

fn make_entity_with_relation(name: &str, target: &str) -> EntityDef {
    use pks_db::entity::relation::{AccessLevel, RelationDef};
    let mut relations = std::collections::HashMap::new();
    relations.insert(
        target.to_string(),
        RelationDef {
            target_table: target.to_string(),
            key: "id".to_string(),
            target_key: format!("{}_id", name),
            access: AccessLevel::Auto,
        },
    );
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        relations,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// register_entity
// ---------------------------------------------------------------------------

#[test]
fn register_entity_inserts_into_entity_graph() {
    let (eg, rg) = make_graph();
    let def = make_entity("users");

    register_entity(&eg, &rg, def);

    assert!(eg.get("users").is_some(), "注册后 entity_graph 应包含该表");
}

#[test]
fn register_entity_updates_relation_graph() {
    let (eg, rg) = make_graph();
    let def = make_entity_with_relation("posts", "users");

    register_entity(&eg, &rg, def);

    // relation_graph 应包含 posts 的邻接信息
    let adj = rg.adjacency.read();
    assert!(adj.get("posts").is_some(), "relation_graph 应包含 posts");
}

#[test]
fn register_entity_preserves_existing_entries() {
    let (eg, rg) = make_graph();
    let a = make_entity("a");
    let b = make_entity("b");

    register_entity(&eg, &rg, a);
    register_entity(&eg, &rg, b);

    assert_eq!(eg.len(), 2, "两个实体都应注册");
    assert!(eg.get("a").is_some(), "a 应存在");
    assert!(eg.get("b").is_some(), "b 应存在");
}

#[test]
fn register_entity_overwrites_same_table() {
    let (eg, rg) = make_graph();
    let v1 = EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "v1_field".to_string(),
            field_type: FieldType::Bool,
            ..Default::default()
        }],
        ..Default::default()
    };
    let v2 = EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "v2_field".to_string(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    };

    register_entity(&eg, &rg, v1);
    register_entity(&eg, &rg, v2);

    assert_eq!(eg.len(), 1, "同名表应覆盖而非新增");
    let stored = eg.get("t").expect("表应存在");
    assert_eq!(stored.fields[0].name, "v2_field", "后注册的应覆盖先注册的");
}

// ---------------------------------------------------------------------------
// get_entity
// ---------------------------------------------------------------------------

#[test]
fn get_entity_returns_some_for_registered_table() {
    let (eg, rg) = make_graph();
    let def = make_entity("products");
    register_entity(&eg, &rg, def);

    let result = get_entity(&eg, "products");

    assert!(result.is_some(), "已注册表应返回 Some");
    assert_eq!(result.unwrap().table_name, "products", "表名应匹配");
}

#[test]
fn get_entity_returns_none_for_unregistered_table() {
    let (eg, _rg) = make_graph();

    let result = get_entity(&eg, "nonexistent");

    assert!(result.is_none(), "未注册表应返回 None");
}

#[test]
fn get_entity_returns_none_for_empty_graph() {
    let eg: DashMap<String, EntityDef> = DashMap::new();

    let result = get_entity(&eg, "anything");

    assert!(result.is_none(), "空 entity_graph 应返回 None");
}

// ---------------------------------------------------------------------------
// remove_entity
// ---------------------------------------------------------------------------

#[test]
fn remove_entity_removes_from_entity_graph() {
    let (eg, rg) = make_graph();
    let def = make_entity("t");
    register_entity(&eg, &rg, def);

    remove_entity(&eg, &rg, "t");

    assert!(!eg.get("t").is_some(), "移除后 entity_graph 不应包含该表");
}

#[test]
fn remove_entity_removes_from_relation_graph() {
    let (eg, rg) = make_graph();
    let def = make_entity_with_relation("posts", "users");
    register_entity(&eg, &rg, def);

    remove_entity(&eg, &rg, "posts");

    let adj = rg.adjacency.read();
    assert!(
        !adj.get("posts").is_some(),
        "移除后 relation_graph 不应包含该表"
    );
}

#[test]
fn remove_entity_is_noop_for_nonexistent_table() {
    let (eg, rg) = make_graph();
    let def = make_entity("existing");
    register_entity(&eg, &rg, def);

    // 移除不存在的表不应 panic，也不影响已有数据
    remove_entity(&eg, &rg, "nonexistent");

    assert!(eg.get("existing").is_some(), "已存在的表不应被错误移除");
    assert_eq!(eg.len(), 1, "entity_graph 应仍有一个条目");
}

// ---------------------------------------------------------------------------
// clear_entities
// ---------------------------------------------------------------------------

#[test]
fn clear_entities_clears_entity_graph() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity("a"));
    register_entity(&eg, &rg, make_entity("b"));

    clear_entities(&eg, &rg);

    assert!(eg.is_empty(), "清空后 entity_graph 应为空");
}

#[test]
fn clear_entities_clears_relation_graph() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity_with_relation("a", "b"));

    clear_entities(&eg, &rg);

    let adj = rg.adjacency.read();
    assert!(adj.is_empty(), "清空后 relation_graph 应为空");
}

#[test]
fn clear_entities_is_idempotent() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity("x"));

    clear_entities(&eg, &rg);
    // 第二次清空不应 panic
    clear_entities(&eg, &rg);

    assert!(eg.is_empty(), "二次清空后 entity_graph 仍为空");
}

// ---------------------------------------------------------------------------
// list_entities
// ---------------------------------------------------------------------------

#[test]
fn list_entities_returns_empty_for_empty_graph() {
    let eg: DashMap<String, EntityDef> = DashMap::new();

    let names = list_entities(&eg);

    assert!(names.is_empty(), "空 entity_graph 应返回空列表");
}

#[test]
fn list_entities_returns_all_table_names() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity("users"));
    register_entity(&eg, &rg, make_entity("posts"));
    register_entity(&eg, &rg, make_entity("comments"));

    let names = list_entities(&eg);

    assert_eq!(names.len(), 3, "应返回 3 个表名");
    assert!(names.contains(&"users".to_string()), "应包含 users");
    assert!(names.contains(&"posts".to_string()), "应包含 posts");
    assert!(names.contains(&"comments".to_string()), "应包含 comments");
}

#[test]
fn list_entities_reflects_remove() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity("a"));
    register_entity(&eg, &rg, make_entity("b"));
    remove_entity(&eg, &rg, "a");

    let names = list_entities(&eg);

    assert_eq!(names, vec!["b".to_string()], "移除后列表应只含剩余表");
}

#[test]
fn list_entities_reflects_overwrite() {
    let (eg, rg) = make_graph();
    register_entity(&eg, &rg, make_entity("t"));
    register_entity(&eg, &rg, make_entity("t")); // 覆盖

    let names = list_entities(&eg);

    assert_eq!(names.len(), 1, "覆盖后应只有一个表");
    assert_eq!(names[0], "t", "表名应为 t");
}
