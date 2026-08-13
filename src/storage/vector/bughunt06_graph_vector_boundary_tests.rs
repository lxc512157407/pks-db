//! BugHunt-06：GraphVector 边界/异常值测试
//!
//! 重点：非 L2 metric 的 semantic_join 剪枝正确性、带 label_filter 的图遍历语义、孤立/异常边界输入。
use crate::storage::vector::{
    DistanceMetric, GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery,
};
use std::collections::HashMap;

fn node(id: u64, label: &str, embedding: Vec<f32>) -> GraphVectorNode {
    GraphVectorNode {
        id,
        label: label.to_string(),
        embedding,
        properties: HashMap::new(),
    }
}

fn edge(source: u64, target: u64, label: &str) -> GraphEdge {
    GraphEdge {
        source,
        target,
        label: label.to_string(),
        weight: 1.0,
    }
}

#[test]
fn semantic_join_cosine_must_not_prune_by_l2_norm_difference() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::Cosine);
    idx.add_node(node(1, "a", vec![1.0, 0.0]));
    idx.add_node(node(2, "b", vec![1000.0, 0.0]));

    let results = idx.semantic_join("a", "b", 0.001);

    assert_eq!(
        results.len(),
        1,
        "同方向向量 cosine 距离为 0，不能因 L2 范数差过大被剪枝"
    );
    assert_eq!(results[0].0, 1);
    assert_eq!(results[0].1, 2);
    assert!(results[0].2.abs() <= 0.001);
}

#[test]
fn semantic_join_inner_product_must_not_use_l2_triangle_pruning() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::InnerProduct);
    idx.add_node(node(1, "query", vec![100.0, 0.0]));
    idx.add_node(node(2, "candidate", vec![100.0, 0.0]));

    let results = idx.semantic_join("query", "candidate", -9999.0);

    assert_eq!(
        results.len(),
        1,
        "InnerProduct 距离不是 L2 距离，不能用 L2 范数窗口剪枝"
    );
    assert_eq!(results[0].0, 1);
    assert_eq!(results[0].1, 2);
    assert!(results[0].2 <= -9999.0);
}

#[test]
fn hybrid_search_label_filter_should_not_stop_graph_expansion_at_start_node() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(1, "person", vec![0.0, 0.0]));
    idx.add_node(node(2, "doc", vec![0.0, 0.1]));
    idx.add_node(node(3, "doc", vec![10.0, 10.0]));
    idx.add_edge(edge(1, 2, "reads"));

    let results = idx.hybrid_search(&HybridQuery {
        query_vector: vec![0.0, 0.0],
        label_filter: Some("doc".to_string()),
        start_node: Some(1),
        max_depth: 1,
        k: 10,
        graph_weight: 1.0,
        metric: DistanceMetric::L2,
    });

    assert_eq!(
        results.len(),
        1,
        "指定 start_node 时，结果应限制在图遍历可达的 label 节点中"
    );
    assert_eq!(results[0].id, 2);
    assert_eq!(
        results[0].path,
        vec![1, 2],
        "label_filter 不应阻断从非目标标签起点继续扩展"
    );
}

#[test]
fn hybrid_search_missing_start_node_with_orphan_edge_must_not_return_reachable_target() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(2, "doc", vec![0.0, 0.0]));
    idx.add_edge(edge(999, 2, "orphan"));

    let results = idx.hybrid_search(&HybridQuery {
        query_vector: vec![0.0, 0.0],
        label_filter: Some("doc".to_string()),
        start_node: Some(999),
        max_depth: 1,
        k: 10,
        graph_weight: 1.0,
        metric: DistanceMetric::L2,
    });

    assert!(
        results.is_empty(),
        "不存在的 start_node 不应通过孤立 adjacency 返回真实节点"
    );
}

#[test]
fn add_node_rejects_wrong_dimension_without_changing_stats() {
    let mut idx = GraphVectorIndex::new(3, DistanceMetric::L2);
    idx.add_node(node(1, "bad", vec![1.0, 2.0]));
    let stats = idx.stats();
    assert_eq!(stats.node_count, 0);
    assert_eq!(stats.edge_count, 0);
}

#[test]
fn vector_search_empty_and_k_zero_are_safe() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    assert!(idx.vector_search(&[0.0, 0.0], 10).is_empty());

    idx.add_node(node(1, "n", vec![0.0, 0.0]));
    assert!(idx.vector_search(&[0.0, 0.0], 0).is_empty());
}

#[test]
fn self_loop_edge_does_not_cause_infinite_traversal() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(1, "doc", vec![0.0, 0.0]));
    idx.add_edge(edge(1, 1, "self"));

    let results = idx.hybrid_search(&HybridQuery {
        query_vector: vec![0.0, 0.0],
        label_filter: Some("doc".to_string()),
        start_node: Some(1),
        max_depth: 100,
        k: 10,
        graph_weight: 1.0,
        metric: DistanceMetric::L2,
    });

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, 1);
    assert_eq!(results[0].path, vec![1]);
}

#[test]
fn vector_search_with_nan_query_does_not_panic_or_return_nan_scores() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(1, "n", vec![0.0, 0.0]));

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.vector_search(&[f32::NAN, 0.0], 1)
    }));

    assert!(result.is_ok(), "NaN 查询向量不应导致排序 panic");
    let rows = result.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1.is_finite(), "对外返回的 score 不应是 NaN/Inf");
}

#[test]
fn vector_search_large_index_k_zero_must_not_panic() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    for i in 0..1001u64 {
        idx.add_node(node(i, "n", vec![i as f32, 0.0]));
    }

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.vector_search(&[0.0, 0.0], 0)
    }));

    assert!(
        result.is_ok(),
        "大规模 LSH 回退路径 k=0 不应触发 select_nth_unstable 越界 panic"
    );
    assert!(result.unwrap().is_empty());
}

#[test]
fn semantic_join_negative_threshold_returns_empty_without_panic() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(1, "a", vec![0.0, 0.0]));
    idx.add_node(node(2, "b", vec![0.0, 0.0]));

    let result = std::panic::catch_unwind(|| idx.semantic_join("a", "b", -1.0));
    assert!(result.is_ok(), "负 threshold 不应 panic");
    assert!(result.unwrap().is_empty(), "负 threshold 应表示无匹配");
}

#[test]
fn semantic_join_nan_threshold_returns_empty_without_nan_results() {
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(node(1, "a", vec![0.0, 0.0]));
    idx.add_node(node(2, "b", vec![0.0, 0.0]));

    let result = std::panic::catch_unwind(|| idx.semantic_join("a", "b", f32::NAN));
    assert!(result.is_ok(), "NaN threshold 不应 panic");
    assert!(result.unwrap().is_empty(), "NaN threshold 应安全视为无匹配");
}
