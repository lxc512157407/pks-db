//! GraphRAG 模块单元测试

use std::collections::{HashMap, HashSet};

use super::super::graph_stream::HourglassSketch;
use super::super::kg_reasoner::{KnowledgeGraph, Triple};
use super::gnn_search::entity_hash;
use super::rerank::has_path;
use super::*;

#[test]
fn test_entity_extractor_basic() {
    let extractor = EntityExtractor::with_default();
    let triples = extractor.extract("machine learning uses neural networks", None);
    assert!(!triples.is_empty(), "should extract some triples");

    let co_occurs: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with")
        .collect();
    assert!(!co_occurs.is_empty(), "should have co-occurrence triples");
}

#[test]
fn test_entity_extractor_pattern() {
    let extractor = EntityExtractor::with_default();
    let triples = extractor.extract("rust uses ownership model", None);

    let uses_triples: Vec<_> = triples.iter().filter(|t| t.predicate == "uses").collect();
    assert!(!uses_triples.is_empty(), "should extract 'uses' pattern");
    assert_eq!(uses_triples[0].subject, "rust");
    assert_eq!(uses_triples[0].object, "ownership");
}

#[test]
fn test_entity_extractor_batch() {
    let extractor = EntityExtractor::with_default();
    let docs = vec![
        (1u64, "database contains user records"),
        (2u64, "api connects to database"),
    ];
    let triples = extractor.extract_batch(&docs);
    assert!(!triples.is_empty());

    let doc1_triples: Vec<_> = triples
        .iter()
        .filter(|t| t.source_doc_id == Some(1))
        .collect();
    assert!(!doc1_triples.is_empty());
}

#[test]
fn test_semantic_ripple_basic() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("entity_a", "rel", "entity_b"));
    kg.add_triple(Triple::new("entity_b", "rel", "entity_c"));
    kg.add_triple(Triple::new("entity_c", "rel", "entity_d"));

    let sketch = HourglassSketch::with_default();
    let result = semantic_ripple(
        &kg,
        &sketch,
        &["entity_a".to_string()],
        &RippleConfig {
            max_hops: 3,
            decay: 0.6,
            ..Default::default()
        },
    );

    let entities: Vec<&str> = result.iter().map(|r| r.entity.as_str()).collect();
    assert!(entities.contains(&"entity_b"), "should reach entity_b");
    assert!(entities.contains(&"entity_c"), "should reach entity_c");
    assert!(
        result[0].entity == "entity_a"
            || result[0].ripple_score >= result.last().map(|r| r.ripple_score).unwrap_or(0.0)
    );
}

#[test]
fn test_semantic_ripple_hotspot_boost() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("seed", "rel", "normal"));
    kg.add_triple(Triple::new("seed", "rel", "hot_entity"));

    let mut sketch = HourglassSketch::with_default();
    for _ in 0..20 {
        sketch.add_edge("hot_entity", "other", 1);
    }

    let result = semantic_ripple(
        &kg,
        &sketch,
        &["seed".to_string()],
        &RippleConfig {
            hotspot_boost: 2.0,
            ..Default::default()
        },
    );

    let hot = result.iter().find(|r| r.entity == "hot_entity");
    let normal = result.iter().find(|r| r.entity == "normal");

    if let (Some(h), Some(n)) = (hot, normal) {
        assert!(
            h.ripple_score > n.ripple_score,
            "hotspot should have higher score"
        );
        assert!(h.is_hotspot, "should be marked as hotspot");
    }
}

#[test]
fn test_community_detection_basic() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("B", "rel", "C"));
    kg.add_triple(Triple::new("A", "rel", "C"));
    kg.add_triple(Triple::new("D", "rel", "E"));
    kg.add_triple(Triple::new("E", "rel", "F"));
    kg.add_triple(Triple::new("D", "rel", "F"));
    kg.add_triple(Triple::new("C", "weak", "D"));

    let communities = detect_communities(&kg);
    assert!(!communities.is_empty(), "should detect communities");
    assert!(
        communities.len() >= 2,
        "should have at least 2 communities, got {}",
        communities.len()
    );
}

#[test]
fn test_community_detection_single() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("X", "rel", "Y"));

    let communities = detect_communities(&kg);
    assert!(!communities.is_empty());
    assert_eq!(
        communities.iter().map(|c| c.members.len()).sum::<usize>(),
        2
    );
}

#[test]
fn test_community_detection_empty() {
    let kg = KnowledgeGraph::new();
    let communities = detect_communities(&kg);
    assert!(communities.is_empty());
}

#[test]
fn test_has_path() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("B", "rel", "C"));
    kg.add_triple(Triple::new("C", "rel", "D"));

    assert!(has_path(&kg, "A", "D", 5));
    assert!(has_path(&kg, "A", "B", 1));
    assert!(!has_path(&kg, "A", "X", 5));
}

#[test]
fn test_graph_rerank() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("rust", "is", "language"));
    kg.add_triple(Triple::new("rust", "has", "ownership"));

    let communities = vec![Community {
        id: 0,
        members: vec!["rust".into(), "language".into(), "ownership".into()],
        modularity: 0.5,
        summary_entity: "rust".into(),
    }];

    let mut doc_entity_map = HashMap::new();
    doc_entity_map.insert(1u64, vec!["rust".into(), "language".into()]);
    doc_entity_map.insert(2u64, vec!["python".into()]);

    let results = vec![(1u64, 1.0), (2u64, 0.9)];
    let reranked = graph_rerank(
        &results,
        &kg,
        &communities,
        &["rust".to_string()],
        &doc_entity_map,
        &RerankConfig::default(),
    );

    let doc1_score = reranked
        .iter()
        .find(|(id, _)| *id == 1)
        .map(|&(_, s)| s)
        .unwrap_or(0.0);
    let doc2_score = reranked
        .iter()
        .find(|(id, _)| *id == 2)
        .map(|&(_, s)| s)
        .unwrap_or(0.0);
    assert!(
        doc1_score > doc2_score,
        "doc 1 should be boosted: {} vs {}",
        doc1_score,
        doc2_score
    );
}

#[test]
fn test_graph_rag_engine_insert_and_search() {
    let mut engine = GraphRagEngine::new(32);
    engine
        .insert_doc(1, "machine learning uses neural networks for deep learning")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(2, "rust programming language uses ownership model")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(3, "database contains records and uses indexing")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(4, "neural networks enables machine learning applications")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(5, "deep learning is part of machine learning")
        .expect("insert_doc 应成功");

    assert!(engine.doc_count() >= 5);
    assert!(
        engine.kg_stats().num_triples > 0,
        "should have extracted triples"
    );

    let results = engine
        .search("machine learning neural networks", 3)
        .expect("search 应成功");
    assert!(!results.is_empty(), "should return results");

    let found_ids: Vec<u64> = results.iter().map(|r| r.doc_id).collect();
    assert!(
        found_ids.contains(&1) || found_ids.contains(&4) || found_ids.contains(&5),
        "relevant docs should be in results: {:?}",
        found_ids
    );
}

#[test]
fn test_graph_rag_engine_communities() {
    let mut engine = GraphRagEngine::new(32);
    engine
        .insert_doc(1, "rust uses ownership and borrowing")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(2, "ownership is part of rust memory safety")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(3, "database indexing uses b-tree structures")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(4, "b-tree is common in database systems")
        .expect("insert_doc 应成功");

    let communities = engine.get_communities();
    assert!(!communities.is_empty(), "should detect communities");
    let total_members: usize = communities.iter().map(|c| c.members.len()).sum();
    assert!(total_members > 0);
}

#[test]
fn test_graph_rag_result_score_breakdown() {
    let mut engine = GraphRagEngine::new(32);
    engine
        .insert_doc(1, "rust programming language")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(2, "python programming language")
        .expect("insert_doc 应成功");

    let results = engine.search("rust programming", 2).expect("search 应成功");
    if !results.is_empty() {
        assert!(results[0].score > 0.0);
        assert!(results[0].score_breakdown.rrf_score >= 0.0);
    }
}

#[test]
fn test_entity_hash_unique() {
    let h1 = entity_hash("rust");
    let h2 = entity_hash("python");
    assert_ne!(h1, h2, "different entities should have different hashes");
    assert!(h1 & (1u64 << 63) != 0);
}

#[test]
fn test_build_responses() {
    let result = GraphRagResult {
        doc_id: 1,
        score: 0.95,
        entities: vec!["rust".into(), "language".into()],
        communities: vec![0],
        score_breakdown: ScoreBreakdown {
            rrf_score: 0.8,
            graph_boost: 0.15,
            ripple_boost: 0.0,
        },
    };

    let resp = build_graph_rag_search_response(&[result]);
    assert_eq!(resp["action"], "graph_rag_search");
    assert_eq!(resp["count"], 1);

    let comm = Community {
        id: 0,
        members: vec!["rust".into()],
        modularity: 0.5,
        summary_entity: "rust".into(),
    };
    let comm_resp = build_communities_response(&[comm]);
    assert_eq!(comm_resp["action"], "graph_rag_communities");
    assert_eq!(comm_resp["count"], 1);
}

#[test]
fn test_ripple_search_api() {
    let mut engine = GraphRagEngine::new(32);
    engine
        .insert_doc(1, "alpha connects to beta")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(2, "beta connects to gamma")
        .expect("insert_doc 应成功");

    let ripple = engine.ripple_search(
        &["alpha".to_string()],
        &RippleConfig {
            max_hops: 3,
            ..Default::default()
        },
    );
    assert!(!ripple.is_empty());
}

#[test]
fn test_entity_docs_api() {
    let mut engine = GraphRagEngine::new(32);
    engine
        .insert_doc(1, "rust programming")
        .expect("insert_doc 应成功");
    engine
        .insert_doc(2, "rust memory safety")
        .expect("insert_doc 应成功");

    let docs = engine.entity_docs("rust");
    assert!(!docs.is_empty(), "rust should be linked to docs");
}

#[test]
fn test_extractor_dedup() {
    let extractor = EntityExtractor::with_default();
    let triples = extractor.extract("hello hello world world", None);

    let mut unique_keys = HashSet::new();
    for t in &triples {
        let key = (t.subject.clone(), t.predicate.clone(), t.object.clone());
        assert!(unique_keys.insert(key), "should not have duplicate triples");
    }
}
