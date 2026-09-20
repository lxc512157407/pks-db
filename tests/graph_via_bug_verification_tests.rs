//! entity/graph.rs via消歧逻辑bug验证测试
//!
//! Bug: 当via指定了不存在的key时，即使存在可达target的边，find_path返回None
//! 期望: via应该只是优先级提示，fallback到任意可达边

use pks_db::entity::graph::{RelationGraph, find_join_path};
use pks_db::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use std::collections::HashMap;

fn make_table_with_edges(name: &str, edges: Vec<(&str, &str, &str)>) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: edges
            .into_iter()
            .map(|(t, k, tk)| {
                (
                    t.to_string(),
                    RelationDef {
                        target_table: t.to_string(),
                        key: k.to_string(),
                        target_key: tk.to_string(),
                        access: AccessLevel::Auto,
                    },
                )
            })
            .collect(),
        ..Default::default()
    }
}

fn empty_table(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// Bug验证：via指定不存在的key，存在可达边但返回None
#[test]
fn bug_via_nonexistent_key_should_fallback() {
    let graph = RelationGraph::new();
    // A -> B 只有一条边，key="real_key"
    graph.load_entity(&make_table_with_edges("A", vec![("B", "real_key", "id")]));
    graph.load_entity(&empty_table("B"));

    // via指定了不存在的key
    let mut via = HashMap::new();
    via.insert("A".to_string(), "nonexistent_key".to_string());

    let path = find_join_path(&graph, "A", "B", Some(&via));

    // 期望：fallback到真实存在的边
    println!("via不匹配时的路径: {:?}", path);

    // 这是一个真实的bug：应该返回Some，但返回了None
    assert!(
        path.is_some(),
        "BUG: via指定不存在的key时应fallback到可达边，但返回了None"
    );
}

/// 对比：via匹配时正常工作
#[test]
fn via_matching_key_works() {
    let graph = RelationGraph::new();
    graph.load_entity(&make_table_with_edges("A", vec![("B", "real_key", "id")]));
    graph.load_entity(&empty_table("B"));

    let mut via = HashMap::new();
    via.insert("A".to_string(), "real_key".to_string());

    let path = find_join_path(&graph, "A", "B", Some(&via));
    assert!(path.is_some());
    assert_eq!(path.unwrap()[0].source_key, "real_key");
}

/// Bug验证：多跳路径中，中间表的via不匹配导致整条路径丢失
#[test]
fn bug_via_nonexistent_key_multihop() {
    let graph = RelationGraph::new();
    // A -> B -> C
    graph.load_entity(&make_table_with_edges("A", vec![("B", "ab_key", "id")]));
    graph.load_entity(&make_table_with_edges("B", vec![("C", "bc_key", "id")]));
    graph.load_entity(&empty_table("C"));

    // via对B指定了不存在的key
    let mut via = HashMap::new();
    via.insert("B".to_string(), "wrong_key".to_string());

    let path = find_join_path(&graph, "A", "C", Some(&via));
    println!("多跳via不匹配: {:?}", path);

    // 期望：fallback，找到 A->B->C 路径
    assert!(path.is_some(), "BUG: 多跳路径中间表via不匹配时应fallback");
}

/// 验证via优先级：via匹配的边应优先于via不匹配的边
#[test]
fn via_priority_correct() {
    let graph = RelationGraph::new();
    // A有两条边到B：preferred和normal
    graph.load_entity(&make_table_with_edges(
        "A",
        vec![("B", "normal_key", "id"), ("B", "preferred_key", "id")],
    ));
    graph.load_entity(&empty_table("B"));

    let mut via = HashMap::new();
    via.insert("A".to_string(), "preferred_key".to_string());

    let path = find_join_path(&graph, "A", "B", Some(&via));
    assert!(path.is_some());
    // via应该优先选择preferred_key
    assert_eq!(
        path.unwrap()[0].source_key,
        "preferred_key",
        "via应优先选择匹配的key"
    );
}
