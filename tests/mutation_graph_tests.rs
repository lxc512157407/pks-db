#![allow(clippy::unnecessary_get_then_check)]
//! ROUND-16: 变异攻击测试 - RelationGraph 深度边界测试
//!
//! 使用 PksDb 高层 API 构建关系图，测试 find_join_path 边界

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;

use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::graph::{RelationGraph, find_join_path, find_join_paths};
use pks_db::entity::relation::{AccessLevel, RelationDef};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

// ============================================================================
// 辅助函数
// ============================================================================

fn make_relation(target: &str, key: &str, target_key: &str) -> RelationDef {
    RelationDef {
        target_table: target.to_string(),
        key: key.to_string(),
        target_key: target_key.to_string(),
        access: AccessLevel::Auto,
    }
}

fn make_entity(table: &str, relations: Vec<(&str, RelationDef)>) -> EntityDef {
    let mut rel_map = std::collections::HashMap::new();
    for (name, rel) in relations {
        rel_map.insert(name.to_string(), rel);
    }
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        relations: rel_map,
        ..Default::default()
    }
}

// ============================================================================
// 基础路径查找测试
// ============================================================================

/// 变异攻击：直连路径
#[test]
fn mutation_graph_direct_path() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![("r1", make_relation("b", "id", "a_id"))],
    ));
    graph.load_entity(&make_entity("b", vec![]));

    let path = find_join_path(&graph, "a", "b", None);
    assert!(path.is_some(), "a → b 应该有路径");
    let path = path.unwrap();
    assert_eq!(path.len(), 1, "直连路径应该有1跳");
    assert_eq!(path[0].table, "b");
}

/// 变异攻击：两跳路径
#[test]
fn mutation_graph_two_hop_path() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![("r1", make_relation("b", "id", "a_id"))],
    ));
    graph.load_entity(&make_entity(
        "b",
        vec![("r1", make_relation("c", "id", "b_id"))],
    ));
    graph.load_entity(&make_entity("c", vec![]));

    let path = find_join_path(&graph, "a", "c", None);
    assert!(path.is_some(), "a → c 应该有路径");
    let path = path.unwrap();
    assert_eq!(path.len(), 2, "两跳路径应该有2跳");
}

/// 变异攻击：source == target 返回空路径
#[test]
fn mutation_graph_source_equals_target() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity("a", vec![]));

    let path = find_join_path(&graph, "a", "a", None);
    assert!(path.is_some(), "source == target 应该返回 Some");
    let path = path.unwrap();
    assert_eq!(path.len(), 0, "source == target 应该返回空路径");
}

/// 变异攻击：不可达路径
#[test]
fn mutation_graph_unreachable_path() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity("a", vec![]));
    graph.load_entity(&make_entity("b", vec![]));

    let path = find_join_path(&graph, "a", "b", None);
    assert!(path.is_none(), "a → b 不可达应该返回 None");
}

/// 变异攻击：循环图不应死循环
#[test]
fn mutation_graph_cycle_no_infinite_loop() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![("r1", make_relation("b", "id", "a_id"))],
    ));
    graph.load_entity(&make_entity(
        "b",
        vec![("r1", make_relation("a", "id", "b_id"))],
    ));

    let path = find_join_path(&graph, "a", "a", None);
    assert!(path.is_some(), "a → a 应该返回路径（空）");
}

/// 变异攻击：多条路径应返回最短
#[test]
fn mutation_graph_shortest_path() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![
            ("r1", make_relation("c", "id", "a_id")),
            ("r2", make_relation("b", "id", "a_id")),
        ],
    ));
    graph.load_entity(&make_entity(
        "b",
        vec![("r1", make_relation("c", "id", "b_id"))],
    ));
    graph.load_entity(&make_entity("c", vec![]));

    let path = find_join_path(&graph, "a", "c", None);
    assert!(path.is_some(), "a → c 应该有路径");
    let path = path.unwrap();
    assert_eq!(path.len(), 1, "应该返回最短路径（1跳）");
}

/// 变异攻击：via 消歧
#[test]
fn mutation_graph_via_disambiguation() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![
            ("r1", make_relation("b", "id", "a_id")),
            ("r2", make_relation("b", "code", "a_code")),
        ],
    ));
    graph.load_entity(&make_entity("b", vec![]));

    let mut via = HashMap::new();
    via.insert("a".to_string(), "code".to_string());

    let path = find_join_path(&graph, "a", "b", Some(&via));
    assert!(path.is_some(), "a → b 应该有路径");
    let path = path.unwrap();
    assert_eq!(path[0].source_key, "code", "应该使用 via 指定的 key");
}

/// 变异攻击：find_paths 多目标
#[test]
fn mutation_graph_find_paths_multiple_targets() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![
            ("r1", make_relation("b", "id", "a_id")),
            ("r2", make_relation("c", "id", "a_id")),
        ],
    ));
    graph.load_entity(&make_entity("b", vec![]));
    graph.load_entity(&make_entity("c", vec![]));

    let targets = vec!["b".to_string(), "c".to_string(), "d".to_string()];
    let paths = find_join_paths(&graph, "a", &targets, None);

    assert_eq!(paths.len(), 2, "应该找到 b 和 c 两条路径");
    assert!(paths.get("b").is_some());
    assert!(paths.get("c").is_some());
    assert!(!paths.get("d").is_some(), "d 不存在，不应有路径");
}

/// 变异攻击：find_paths source 在 targets 中
#[test]
fn mutation_graph_find_paths_source_in_targets() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![("r1", make_relation("b", "id", "a_id"))],
    ));
    graph.load_entity(&make_entity("b", vec![]));

    let targets = vec!["a".to_string(), "b".to_string()];
    let paths = find_join_paths(&graph, "a", &targets, None);

    assert_eq!(paths.len(), 1, "应该只有 b 的路径");
    assert!(paths.get("b").is_some());
    assert!(!paths.get("a").is_some(), "source 不应在结果中");
}

/// 变异攻击：不存在的 source
#[test]
fn mutation_graph_nonexistent_source() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity("b", vec![]));

    let path = find_join_path(&graph, "nonexistent", "b", None);
    assert!(path.is_none(), "不存在的 source 应该返回 None");
}

/// 变异攻击：不存在的 target
#[test]
fn mutation_graph_nonexistent_target() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![("r1", make_relation("b", "id", "a_id"))],
    ));

    let path = find_join_path(&graph, "a", "nonexistent", None);
    assert!(path.is_none(), "不存在的 target 应该返回 None");
}

/// 变异攻击：菱形图（a → b, a → c, b → d, c → d）
#[test]
fn mutation_graph_diamond_shape() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_entity(
        "a",
        vec![
            ("r1", make_relation("b", "id", "a_id")),
            ("r2", make_relation("c", "id", "a_id")),
        ],
    ));
    graph.load_entity(&make_entity(
        "b",
        vec![("r1", make_relation("d", "id", "b_id"))],
    ));
    graph.load_entity(&make_entity(
        "c",
        vec![("r1", make_relation("d", "id", "c_id"))],
    ));
    graph.load_entity(&make_entity("d", vec![]));

    let path = find_join_path(&graph, "a", "d", None);
    assert!(path.is_some(), "a → d 应该有路径");
    let path = path.unwrap();
    assert_eq!(path.len(), 2, "菱形图 a → d 应该是2跳");
}

/// 防止编译器警告未使用的导入
#[test]
fn _ensure_imports_used() {
    let _: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
    let _: DashMap<String, EntityDef> = DashMap::new();
}
