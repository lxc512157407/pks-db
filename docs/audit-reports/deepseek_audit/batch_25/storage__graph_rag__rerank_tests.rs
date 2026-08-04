//! graph_rag::rerank 图感知重排序单元测试（铁律 16：src/ 内嵌）。
//!
//! 覆盖 graph_rerank（pub）+ has_path（pub(crate) BFS 路径验证）。此前零覆盖。

use crate::storage::graph_rag::rerank::{RerankConfig, graph_rerank, has_path};
use crate::storage::graph_rag::community::Community;
use crate::storage::kg_reasoner::{KnowledgeGraph, Triple};
use std::collections::HashMap;

/// 构造 a knows b, b knows c 的图谱。
fn kg_chain() -> KnowledgeGraph {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "knows", "b"));
    kg.add_triple(Triple::new("b", "knows", "c"));
    kg
}

// ===== has_path =====

#[test]
fn has_path_self_returns_true() {
    let kg = kg_chain();
    assert!(has_path(&kg, "a", "a", 3), "start==target 应返回 true");
}

#[test]
fn has_path_direct_neighbor() {
    let kg = kg_chain();
    assert!(has_path(&kg, "a", "b", 3));
}

#[test]
fn has_path_two_hops_reachable() {
    let kg = kg_chain();
    assert!(has_path(&kg, "a", "c", 3), "a-b-c 两跳应可达");
}

#[test]
fn has_path_no_connection_returns_false() {
    let kg = kg_chain();
    assert!(!has_path(&kg, "a", "z", 3), "z 不在图谱应无路径");
}

#[test]
fn has_path_respects_max_depth() {
    let kg = kg_chain();
    // a→c 两跳，max_depth=1 不够
    assert!(!has_path(&kg, "a", "c", 1), "max_depth=1 不应到达 c");
}

// ===== graph_rerank =====

#[test]
fn graph_rerank_empty_results_returns_empty() {
    let kg = kg_chain();
    let config = RerankConfig::default();

    let reranked = graph_rerank(&[], &kg, &[], &[], &HashMap::new(), &config);

    assert!(reranked.is_empty());
}

#[test]
fn graph_rerank_preserves_all_doc_ids() {
    let kg = kg_chain();
    let config = RerankConfig::default();
    let results = vec![(1u64, 1.0_f64), (2u64, 0.5)];

    let reranked = graph_rerank(&results, &kg, &[], &[], &HashMap::new(), &config);

    assert_eq!(reranked.len(), 2);
    let ids: Vec<u64> = reranked.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&1) && ids.contains(&2));
}

#[test]
fn graph_rerank_sorts_descending_by_score() {
    let kg = kg_chain();
    let config = RerankConfig::default();
    // doc 1 低分，doc 2 高分（无 boost 时）
    let results = vec![(1u64, 0.3_f64), (2u64, 0.9)];

    let reranked = graph_rerank(&results, &kg, &[], &[], &HashMap::new(), &config);

    assert!(reranked[0].1 >= reranked[1].1, "应按分数降序");
    assert_eq!(reranked[0].0, 2, "高分 doc 2 应排第一");
}

/// 社区匹配 boost：文档实体与查询实体同社区 → 加分。
#[test]
fn graph_rerank_community_boost_increases_score() {
    let kg = kg_chain();
    let communities = vec![Community {
        id: 0,
        members: vec!["a".into(), "b".into()],
        modularity: 0.5,
        summary_entity: "a".into(),
    }];
    let query_entities = vec!["a".to_string()]; // 查询 a 在社区 0
    let doc_entity_map = HashMap::from([(1u64, vec!["b".to_string()])]); // doc 1 含 b（社区 0）
    let config = RerankConfig::default();
    let results = vec![(1u64, 1.0_f64)];

    let reranked = graph_rerank(
        &results,
        &kg,
        &communities,
        &query_entities,
        &doc_entity_map,
        &config,
    );

    assert!(
        reranked[0].1 > 1.0,
        "doc 1 的 b 与查询 a 同社区 0，应加 community_boost，实际: {}",
        reranked[0].1
    );
}

/// 文档不在 doc_entity_map 时 boost=0（分数不变）。
#[test]
fn graph_rerank_unknown_doc_gets_no_boost() {
    let kg = kg_chain();
    let config = RerankConfig::default();
    let doc_entity_map = HashMap::<u64, Vec<String>>::new(); // 空，doc 1 无实体
    let results = vec![(1u64, 1.0_f64)];

    let reranked = graph_rerank(&results, &kg, &[], &[], &doc_entity_map, &config);

    assert_eq!(reranked[0].1, 1.0, "未知文档 boost 应为 0");
}
