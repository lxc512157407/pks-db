#![cfg(feature = "graph")]
use pks_db::storage::graph_stream::*;

#[test]
fn test_basic_add_and_query() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("user:1", "order:5", 1);
    sketch.add_edge("user:1", "order:5", 1);
    sketch.add_edge("user:1", "order:5", 1);

    let weight = sketch.query_edge_weight("user:1", "order:5");
    assert!(weight >= 3, "权重应 >= 3, 实际: {}", weight);
}

#[test]
fn test_nonexistent_edge() {
    let sketch = HourglassSketch::with_default();
    let weight = sketch.query_edge_weight("a", "b");
    assert_eq!(weight, 0);
}

#[test]
fn test_degree_tracking() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("user:1", "order:1", 1);
    sketch.add_edge("user:1", "order:2", 1);
    sketch.add_edge("user:2", "order:1", 1);

    let deg1 = sketch.query_degree("user:1");
    assert_eq!(deg1.out_degree, 2);
    assert_eq!(deg1.in_degree, 0);
    assert_eq!(deg1.total_weight, 2);

    let deg2 = sketch.query_degree("order:1");
    assert_eq!(deg2.in_degree, 2);
    assert_eq!(deg2.out_degree, 0);
}

#[test]
fn test_heavy_edge_promotion() {
    let config = HourglassConfig {
        heavy_threshold: 5,
        ..HourglassConfig::default()
    };
    let mut sketch = HourglassSketch::new(config);

    // 添加足够多次使其成为重量级
    for _ in 0..15 {
        sketch.add_edge("user:1", "product:99", 1);
    }

    let result = sketch.query_edge("user:1", "product:99");
    assert!(result.is_heavy, "权重 >= 阈值的边应被提升到 Stage 2");
    assert!(
        result.estimated_weight >= 5,
        "Stage 2 精确值应 >= 5, 实际: {}",
        result.estimated_weight
    );
}

#[test]
fn test_heavy_edges_list() {
    let config = HourglassConfig {
        heavy_threshold: 3,
        ..HourglassConfig::default()
    };
    let mut sketch = HourglassSketch::new(config);

    for _ in 0..10 {
        sketch.add_edge("a", "b", 1);
    }
    sketch.add_edge("c", "d", 1); // 轻量级

    let heavy = sketch.heavy_edges();
    assert!(!heavy.is_empty(), "应有重量级边");
    assert!(heavy.iter().any(|e| e.src == "a" && e.dst == "b"));
}

#[test]
fn test_top_nodes() {
    let mut sketch = HourglassSketch::with_default();
    for _ in 0..100 {
        sketch.add_edge("popular", "target", 1);
    }
    for _ in 0..10 {
        sketch.add_edge("moderate", "target", 1);
    }

    let top = sketch.top_nodes(5);
    assert!(!top.is_empty());
    assert_eq!(top.len(), 3, "应有 3 个不同节点");
    assert_eq!(top[0].node, "target");
    assert_eq!(top[0].total_weight, 110);
    assert_eq!(top[1].node, "popular");
    assert_eq!(top[1].out_degree, 100);
}

#[test]
fn test_multiple_edges() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("a", "b", 1);
    sketch.add_edge("a", "c", 2);
    sketch.add_edge("a", "d", 3);
    sketch.add_edge("b", "c", 4);

    assert_eq!(sketch.edge_count(), 4);
    assert_eq!(sketch.node_count(), 4); // a, b, c, d
}

#[test]
fn test_edge_count_and_node_count() {
    let mut sketch = HourglassSketch::with_default();
    assert_eq!(sketch.edge_count(), 0);

    sketch.add_edge("x", "y", 1);
    assert_eq!(sketch.edge_count(), 1);
    assert_eq!(sketch.node_count(), 2);
}

#[test]
fn test_query_nonexistent_degree() {
    let sketch = HourglassSketch::with_default();
    let deg = sketch.query_degree("nonexistent");
    assert_eq!(deg.out_degree, 0);
    assert_eq!(deg.in_degree, 0);
}

#[test]
fn test_graph_stream_index() {
    let mut idx = GraphStreamIndex::with_default();
    idx.add_edge("node:1", "node:2", 5);
    idx.add_edge("node:1", "node:3", 3);

    let result = idx.query_edge("node:1", "node:2");
    assert!(result.estimated_weight >= 5);

    assert_eq!(idx.edge_count(), 2);
    assert_eq!(idx.node_count(), 3);
}

#[test]
fn test_large_weight() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("a", "b", u64::MAX / 2);
    sketch.add_edge("a", "b", u64::MAX / 2);
    let weight = sketch.query_edge_weight("a", "b");
    assert!(weight > 0);
}

#[test]
fn test_build_responses() {
    let resp = build_add_edge_response("t", "s", "d", 5);
    assert_eq!(resp["action"], "edge_added");

    let result = EdgeQueryResult {
        src: "s".into(),
        dst: "d".into(),
        estimated_weight: 10,
        is_heavy: true,
    };
    let resp = build_edge_query_response("t", &result);
    assert_eq!(resp["estimated_weight"], 10);

    let deg = DegreeQueryResult {
        node: "n".into(),
        out_degree: 3,
        in_degree: 1,
        total_weight: 10,
    };
    let resp = build_degree_query_response("t", &deg);
    assert_eq!(resp["out_degree"], 3);
}

#[test]
fn test_config_default() {
    let config = HourglassConfig::default();
    assert_eq!(config.rows, 4);
    assert_eq!(config.cols, 1024);
    assert_eq!(config.heavy_threshold, 10);
}
