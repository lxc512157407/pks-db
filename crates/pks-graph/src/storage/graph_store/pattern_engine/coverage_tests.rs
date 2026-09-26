//! plan41 批 18：pattern_engine.rs 补真空——属性约束/数值比较/WHERE 求值树/
//! LIKE 通配/最短路径（既有 tests.rs 只测 happy path 无属性过滤面）。

use super::*;
use crate::storage::graph_store::cypher_parser::parse_cypher;

fn store_with_people() -> GraphStore {
    let mut s = GraphStore::new();
    let alice = s.add_vertex(0, "Alice");
    let bob = s.add_vertex(1, "Bob");
    let carol = s.add_vertex(2, "Carol");
    let _ = s.add_edge(alice, bob, "KNOWS");
    let _ = s.add_edge(bob, carol, "KNOWS");
    s.set_vertex_property(alice, "age", pks_common::column_value::ColumnValue::I64(30));
    s.set_vertex_property(bob, "age", pks_common::column_value::ColumnValue::I64(25));
    s.set_vertex_property(carol, "age", pks_common::column_value::ColumnValue::I64(35));
    s
}

#[test]
fn where_numeric_comparison_filters() {
    let s = store_with_people();
    // age > 28：Alice(30) Carol(35) 命中，Bob(25) 排除
    let p = parse_cypher("MATCH (a) WHERE a.age > 28 RETURN a").unwrap();
    let r = s.match_pattern(&p);
    assert_eq!(r.len(), 2);
    let names: Vec<&str> = r.iter().filter_map(|m| m.get("a")).collect();
    assert!(names.contains(&"Alice") && names.contains(&"Carol"));
    assert!(!names.contains(&"Bob"));

    // age <= 25：仅 Bob
    let p = parse_cypher("MATCH (a) WHERE a.age <= 25 RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 1);
}

#[test]
fn where_and_or_precedence() {
    let s = store_with_people();
    // AND 合取：26 < age < 32 → Alice(30)（Bob=25 被下界排除）
    let p = parse_cypher("MATCH (a) WHERE a.age > 26 AND a.age < 32 RETURN a").unwrap();
    let r = s.match_pattern(&p);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].get("a"), Some("Alice"));

    // OR 析取：age=25 OR age=35 → Bob, Carol
    let p = parse_cypher("MATCH (a) WHERE a.age = 25 OR a.age = 35 RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 2);
}

#[test]
fn where_in_list_filters() {
    let s = store_with_people();
    let p = parse_cypher("MATCH (a) WHERE a.age IN (25, 35) RETURN a").unwrap();
    let r = s.match_pattern(&p);
    assert_eq!(r.len(), 2, "Bob(25) + Carol(35)");
    // name IN（label 特殊路径）
    let p = parse_cypher("MATCH (a) WHERE a.name IN ('Alice', 'Carol') RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 2);
}

#[test]
fn where_like_wildcards() {
    let s = store_with_people();
    // % 前缀
    let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'A%' RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 1, "Alice");
    // _ 单字符（大小写不敏感）
    let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'bob' RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 1, "LIKE 大小写不敏感");
    // 无命中
    let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'X%' RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 0);
}

#[test]
fn node_props_numeric_constraint() {
    // 节点属性约束（非 name）走 vertex_props 数值比较
    let mut s = GraphStore::new();
    let a = s.add_vertex(0, "A");
    let b = s.add_vertex(1, "B");
    s.set_vertex_property(a, "score", pks_common::column_value::ColumnValue::F64(1.5));
    s.set_vertex_property(b, "score", pks_common::column_value::ColumnValue::F64(9.5));

    let p = parse_cypher("MATCH (n {score:9.5}) RETURN n").unwrap();
    let r = s.match_pattern(&p);
    assert_eq!(r.len(), 1, "浮点属性约束命中 B");
    assert_eq!(r[0].get("n"), Some("B"));
}

#[test]
fn property_missing_no_match_not_panic() {
    let s = store_with_people();
    // 属性不存在的节点不匹配（不 panic）
    let p = parse_cypher("MATCH (a {ghost_prop:1}) RETURN a").unwrap();
    assert_eq!(s.match_pattern(&p).len(), 0);
}

#[test]
fn shortest_path_by_label_two_hops() {
    let s = store_with_people();
    let path = shortest_path_by_label(&s, "Alice", "Carol").unwrap();
    assert_eq!(path, vec!["Alice".to_string(), "Bob".to_string(), "Carol".to_string()]);
    // 直接邻居 1 跳
    let path = shortest_path_by_label(&s, "Alice", "Bob").unwrap();
    assert_eq!(path.len(), 2);
    // 不可达（Carol 无出边到 Alice）
    assert!(shortest_path_by_label(&s, "Carol", "Alice").is_none());
    // 未知标签
    assert!(shortest_path_by_label(&s, "Ghost", "Alice").is_none());
    assert!(shortest_path_by_label(&s, "Alice", "Ghost").is_none());
}

#[test]
fn like_match_unit_matrix() {
    use super::filter::like_match;
    assert!(like_match("hello", "hello"));
    assert!(like_match("hello", "h%"));
    assert!(like_match("hello", "%llo"));
    assert!(like_match("hello", "%ell%"));
    assert!(like_match("hello", "h_llo"), "_ 单字符");
    assert!(!like_match("hello", "h_ll"), "长度不符");
    assert!(!like_match("hello", "x%"));
    assert!(like_match("HELLO", "hello%"), "大小写不敏感");
    assert!(like_match("", "%"), "空串配 %");
    assert!(!like_match("", "_"), "空串不配 _");
}
