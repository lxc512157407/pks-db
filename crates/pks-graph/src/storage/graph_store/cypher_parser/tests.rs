use super::*;
mod tests {
    use super::*;
    use crate::storage::graph_store::GraphStore;

    #[test]
    fn test_parse_simple_match() {
        let pattern = parse_cypher("MATCH (a:Person) RETURN a").unwrap();
        assert_eq!(pattern.nodes.len(), 1);
        assert_eq!(pattern.nodes[0].var, "a");
        assert_eq!(pattern.nodes[0].label.as_deref(), Some("Person"));
        assert_eq!(pattern.returns, vec!["a"]);
    }

    #[test]
    fn test_parse_one_hop() {
        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) RETURN b.name").unwrap();
        assert_eq!(pattern.nodes.len(), 2);
        assert_eq!(pattern.edges.len(), 1);
        assert_eq!(pattern.edges[0].label.as_deref(), Some("KNOWS"));
        assert_eq!(pattern.edges[0].direction, EdgeDir::Out);
        assert_eq!(pattern.returns, vec!["b.name"]);
    }

    #[test]
    fn test_parse_variable_length() {
        let pattern =
            parse_cypher("MATCH (a)-[:KNOWS*1..3]->(b) WHERE b.name='Bob' RETURN b").unwrap();
        assert!(pattern.edges[0].is_variable_length());
        assert_eq!(pattern.edges[0].min_hops, 1);
        assert_eq!(pattern.edges[0].max_hops, 3);
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_parse_multi_hop() {
        let pattern =
            parse_cypher("MATCH (a)-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name").unwrap();
        assert_eq!(pattern.edges.len(), 2);
        assert_eq!(pattern.nodes.len(), 3);
        assert_eq!(pattern.edges[0].label.as_deref(), Some("AUTHORED"));
        assert_eq!(pattern.edges[1].label.as_deref(), Some("CITES"));
    }

    #[test]
    fn test_execute_one_hop() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) RETURN b.name").unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_variable_length() {
        let mut store = GraphStore::new();
        // Alice → Bob → Carol → Dave
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let carol = store.add_vertex(2, "Carol");
        let dave = store.add_vertex(3, "Dave");
        store.add_edge(alice, bob, "KNOWS");
        store.add_edge(bob, carol, "KNOWS");
        store.add_edge(carol, dave, "KNOWS");

        // *1..2 → Bob(1), Carol(2)
        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS*1..2]->(b) RETURN b").unwrap();
        let results = store.match_pattern(&pattern);
        let mut reached: Vec<&str> = results.iter().filter_map(|r| r.get("b")).collect();
        reached.sort();
        assert_eq!(reached, vec!["Bob", "Carol"]);
    }

    #[test]
    fn test_execute_multi_hop() {
        let mut store = GraphStore::new();
        // Alice -AUTHORED-> Paper1 -CITES-> Paper2
        let alice = store.add_vertex(0, "Alice");
        let paper1 = store.add_vertex(1, "Paper1");
        let paper2 = store.add_vertex(2, "Paper2");
        store.add_edge(alice, paper1, "AUTHORED");
        store.add_edge(paper1, paper2, "CITES");

        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("q"), Some("Paper2"));
    }

    #[test]
    fn test_shortest_path() {
        let mut store = GraphStore::new();
        let a = store.add_vertex(0, "A");
        let b = store.add_vertex(1, "B");
        let c = store.add_vertex(2, "C");
        let d = store.add_vertex(3, "D");
        store.add_edge(a, b, "R");
        store.add_edge(b, c, "R");
        store.add_edge(c, d, "R");
        store.add_edge(a, d, "DIRECT"); // 捷径

        // A 到 D 的最短路径应该是直接边
        let path = store.shortest_path(a, d).unwrap();
        assert_eq!(path.len(), 2); // A → D
        assert_eq!(path[0], a);
        assert_eq!(path[1], d);
    }

    // ═══════════════════════════════════════════════════════════
    //  WHERE 运算符扩展测试（>/</!=/OR/IN/LIKE）
    // ═══════════════════════════════════════════════════════════

    #[test]
    fn test_where_not_equal() {
        let pattern = parse_cypher("MATCH (a:Person) WHERE a.name != 'Alice' RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_greater_than() {
        let pattern = parse_cypher("MATCH (a:Person) WHERE a.age > 30 RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_or() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.name = 'Alice' OR a.name = 'Bob' RETURN a")
                .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_and_with_comparison() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.age >= 18 AND a.age <= 65 RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_in() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.name IN ('Alice', 'Bob', 'Carol') RETURN a")
                .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_like() {
        let pattern = parse_cypher("MATCH (a:Person) WHERE a.name LIKE 'Al%' RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_complex_or_and() {
        // 混合优先级：AND 优先于 OR
        let pattern = parse_cypher(
            "MATCH (a:Person) WHERE a.age > 30 AND a.name = 'Bob' OR a.name = 'Carol' RETURN a",
        )
        .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_execute_where_or() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // WHERE b.name = 'Bob' OR b.name = 'Carol' → 只匹配 Bob
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name = 'Bob' OR b.name = 'Carol' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_where_not_equal() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // WHERE b.name != 'Carol' → Bob 通过
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name != 'Carol' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_where_in() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // IN 列表包含 Bob
        let pattern = parse_cypher(
            "MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name IN ('Bob', 'Carol') RETURN b",
        )
        .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);

        // IN 列表不包含 Bob
        let pattern = parse_cypher(
            "MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name IN ('Carol', 'Dave') RETURN b",
        )
        .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 0);
    }

    #[test]
    fn test_execute_where_like() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // LIKE 'B%' 匹配 Bob
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name LIKE 'B%' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);

        // LIKE 'X%' 不匹配
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name LIKE 'X%' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 0);
    }
}
