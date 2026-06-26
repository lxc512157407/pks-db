use super::*;
use crate::storage::vector::graph_gnn_rag::differentiable::DifferentiableRetriever;
use crate::storage::vector::graph_gnn_rag::retriever::{GnnRagRetriever, GraphEdge, GraphNode};

#[test]
fn test_gnn_rag() {
    let mut retriever = GnnRagRetriever::new(2);
    retriever.add_node(GraphNode {
        id: 1,
        embedding: vec![1.0, 0.0, 0.0],
        label: "A".into(),
    });
    retriever.add_node(GraphNode {
        id: 2,
        embedding: vec![0.9, 0.1, 0.0],
        label: "B".into(),
    });
    retriever.add_node(GraphNode {
        id: 3,
        embedding: vec![0.0, 0.0, 1.0],
        label: "C".into(),
    });
    retriever.add_edge(GraphEdge {
        source: 1,
        target: 2,
        relation: "related".into(),
        weight: 1.0,
    });
    retriever.add_edge(GraphEdge {
        source: 2,
        target: 3,
        relation: "related".into(),
        weight: 0.5,
    });
    retriever.run_gnn();
    let query = vec![1.0, 0.0, 0.0];
    let results = retriever.retrieve(&query, 2);
    assert!(!results.is_empty());
}

#[test]
fn test_differentiable_retriever() {
    let mut dr = DifferentiableRetriever::new(5);
    let scores = vec![0.9, 0.7, 0.3, 0.1, 0.5];
    let probs = dr.gumbel_softmax_sample(&scores);
    assert_eq!(probs.len(), 5);
    let labels = vec![1.0, 0.8, 0.0, 0.0, 0.3];
    dr.update(&probs, &labels);
}

#[test]
fn test_digra() {
    let mut index = DigraIndex::new();
    index.insert(1, 10.0, &[2, 3]);
    index.insert(2, 20.0, &[1]);
    index.insert(3, 30.0, &[1]);
    let results = index.range_search(&RangeFilter {
        field: "value".into(),
        low: 15.0,
        high: 25.0,
    });
    assert_eq!(results.len(), 1);
    assert!(results.contains(&2));
}
