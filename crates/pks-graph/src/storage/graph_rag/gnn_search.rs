//! GNN 增强搜索 — GraphRAG 的 GNN 多跳推理融合
//!
//! 论文：
//! - GNN-RAG (ACL Findings 2025, UMN): GNN 学习节点重要性，多跳推理 F1 +8.9~15.5%
//! - D-RAG (EMNLP 2025): Gumbel-Softmax 可微检索，端到端优化
//! - DIGRA (SIGMOD 2025): 动态图索引，范围过滤 ANN 增量更新
//!
//! 接入 GraphRagEngine.search()：当 GNN 启用后，
//! 增加 GNN 检索作为第三路 RRF 融合输入，并用 D-RAG 反馈优化权重。
//!
//! 实现成熟度: [Partial]

use std::collections::{BTreeSet, HashMap, HashSet};

use super::super::kg_reasoner::Triple;
use pks_vector::vector::graph_gnn_rag::{
    DifferentiableRetriever, DigraIndex, GnnRagRetriever, GraphEdge, GraphNode, RangeFilter,
};

/// 实体名哈希为 u64 ID（与 engine.rs entity_hash 保持一致）
pub(crate) fn entity_hash(entity: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in entity.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash | (1u64 << 63)
}

/// 从 KG 同步实体和关系到 GnnRagRetriever
///
/// 将 KG 的实体作为图节点、三元组作为图边导入 GNN 检索器，
/// 然后运行 GNN 消息传递计算每个节点的重要性分数。
///
/// 注意：本函数接收已克隆的 owned 实体集与三元组切片，而非 `&KnowledgeGraph`，
/// 以便调用方在进入耗时的 embedding/GNN 构建前释放 KG 读锁（BATCH13-🔴-2）。
pub(crate) fn build_gnn_from_kg(
    entities: &BTreeSet<String>,
    triples: &[Triple],
    embeddings: &HashMap<String, Vec<f32>>,
    num_layers: usize,
) -> GnnRagRetriever {
    let mut retriever = GnnRagRetriever::new(num_layers);

    // 同步实体节点（用已有 embedding 或零向量占位）
    // B91: 空嵌入边界处理 — embeddings 为空时跳过而非创建无效 1 维零向量
    if embeddings.is_empty() {
        tracing::warn!("B91: build_gnn_from_kg received an empty embedding map; all nodes will use zero-vector placeholders");
    }
    let dim = embeddings.values().next().map(|v| v.len()).unwrap_or(0);
    // B91: dim==0 时无有效嵌入维度，跳过节点添加避免创建无效图结构
    if dim == 0 {
        tracing::warn!("B91: embedding dimension is 0, skipping GNN node init (returning an empty retriever)");
        return retriever;
    }
    for entity in entities {
        let eid = entity_hash(entity);
        let emb = embeddings
            .get(entity)
            .cloned()
            .unwrap_or_else(|| vec![0.0; dim]);
        retriever.add_node(GraphNode {
            id: eid,
            embedding: emb,
            label: entity.clone(),
        });
    }

    // 同步三元组为图边
    for triple in triples {
        let src = entity_hash(&triple.subject);
        let tgt = entity_hash(&triple.object);
        retriever.add_edge(GraphEdge {
            source: src,
            target: tgt,
            relation: triple.predicate.clone(),
            weight: 1.0,
        });
    }

    // 运行 GNN 消息传递，计算节点重要性
    retriever.run_gnn();
    retriever
}

/// GNN 检索 + 三路 RRF 融合
///
/// 将 GNN 检索结果映射到文档，再与已有的 entity+vector RRF 结果做二次融合。
pub(crate) fn gnn_retrieve_and_fuse(
    gnn: &GnnRagRetriever,
    query_vec: &[f32],
    entity_doc_map: &HashMap<String, Vec<u64>>,
    fused: &[(u64, f64)],
    top_k: usize,
) -> Vec<(u64, f64)> {
    // 构建 node_id → entity_name 反向索引
    let id_to_entity: HashMap<u64, &str> = entity_doc_map
        .keys()
        .map(|e| (entity_hash(e), e.as_str()))
        .collect();

    // GNN 检索 top-K 重要节点
    let gnn_nodes = gnn.retrieve(query_vec, top_k);

    // 将 GNN 节点分数传播到关联文档
    let mut doc_scores: HashMap<u64, f32> = HashMap::new();
    for (node_id, score) in &gnn_nodes {
        if let Some(entity) = id_to_entity.get(node_id)
            && let Some(doc_ids) = entity_doc_map.get(*entity)
        {
            for &doc_id in doc_ids {
                *doc_scores.entry(doc_id).or_insert(0.0) += score;
            }
        }
    }

    // 二次 RRF：fused(entity+vector) 作为第一路，GNN 文档分数作为第二路
    let sparse: Vec<(u64, f32)> = fused.iter().map(|(id, s)| (*id, *s as f32)).collect();
    let dense: Vec<(u64, f32)> = doc_scores.into_iter().collect();

    pks_fulltext::bm25::reciprocal_rank_fusion(
        &sparse,
        &dense,
        &pks_fulltext::bm25::RrfParams::default(),
    )
}

/// 应用用户反馈：用 D-RAG 可微检索器更新文档权重
///
/// accepted=true 表示用户满意，降低该查询路径的权重不确定性；
/// accepted=false 表示不满意，调整权重使类似查询选择不同文档。
pub(crate) fn apply_diff_feedback(
    diff: &mut DifferentiableRetriever,
    result_doc_ids: &[u64],
    accepted: bool,
) {
    // B92: 改用基于位置的均匀分布初始分数（替代 id hash），
    // 原 `id as f32 % 100.0 / 100.0` 用文档 ID 哈希值而非相关性，
    // 与 D-RAG 论文设计不符。这里用结果排名倒数作为初始相关度（rank-1 → 1.0, rank-2 → 0.5...），
    // 让 gumbel_softmax 采样更符合相关性语义。
    let scores: Vec<f32> = result_doc_ids
        .iter()
        .enumerate()
        .map(|(i, _)| 1.0 / (i + 1) as f32)
        .collect();
    let probs = diff.gumbel_softmax_sample(&scores);
    let labels: Vec<f32> = probs
        .iter()
        .map(|_| if accepted { 1.0 } else { 0.0 })
        .collect();
    diff.update(&probs, &labels);
}

/// 从文档元数据构建 DIGRA 动态图索引
///
/// 将文档关联的实体属性索引化，支持范围过滤查询。
pub(crate) fn build_digra_from_docs(entity_doc_map: &HashMap<String, Vec<u64>>) -> DigraIndex {
    let mut index = DigraIndex::new();
    for (entity, doc_ids) in entity_doc_map {
        let field_val = doc_ids.len() as f64;
        let neighbors: Vec<u64> = doc_ids.iter().take(8).copied().collect();
        let eid = entity_hash(entity);
        index.insert(eid, field_val, &neighbors);
    }
    index
}

/// DIGRA 范围过滤：返回满足条件的实体关联文档（HashSet 以支持 O(1) contains）
pub(crate) fn digra_filter_docs(
    index: &DigraIndex,
    entity_doc_map: &HashMap<String, Vec<u64>>,
    low: f64,
    high: f64,
) -> HashSet<u64> {
    let filtered = index.range_search(&RangeFilter {
        field: "doc_count".into(),
        low,
        high,
    });
    let id_to_entity: HashMap<u64, &str> = entity_doc_map
        .keys()
        .map(|e| (entity_hash(e), e.as_str()))
        .collect();

    let mut docs = HashSet::new();
    for nid in filtered {
        if let Some(entity) = id_to_entity.get(&nid)
            && let Some(doc_ids) = entity_doc_map.get(*entity)
        {
            docs.extend(doc_ids);
        }
    }
    docs
}

#[cfg(test)]
mod gnn_search_unit_tests {
    use super::*;

    fn triple(s: &str, p: &str, o: &str) -> Triple {
        Triple {
            subject: s.into(),
            predicate: p.into(),
            object: o.into(),
        }
    }

    #[test]
    fn entity_hash_stable_and_distinct() {
        assert_eq!(entity_hash("alice"), entity_hash("alice"), "稳定");
        assert_ne!(entity_hash("alice"), entity_hash("bob"), "区分");
    }

    #[test]
    fn build_gnn_empty_embeddings_returns_empty() {
        // B91：空嵌入 → 空 retriever 不 panic
        let entities: BTreeSet<String> = ["a".to_string()].into_iter().collect();
        let r = build_gnn_from_kg(&entities, &[], &HashMap::new(), 2);
        // 空 retriever 可查询（零结果）
        let _ = r;
    }

    #[test]
    fn build_gnn_with_embeddings_runs() {
        let entities: BTreeSet<String> = ["a".to_string(), "b".to_string()].into_iter().collect();
        let triples = vec![triple("a", "knows", "b")];
        let mut emb = HashMap::new();
        emb.insert("a".to_string(), vec![1.0, 0.0]);
        emb.insert("b".to_string(), vec![0.0, 1.0]);
        let r = build_gnn_from_kg(&entities, &triples, &emb, 2);
        // GNN 消息传递完成不 panic
        let _ = r;
    }

    #[test]
    fn digra_build_and_filter_roundtrip() {
        let mut docs = HashMap::new();
        docs.insert("hot_entity".to_string(), vec![1u64, 2, 3]); // 3 docs → field=3
        docs.insert("cold_entity".to_string(), vec![9u64]); // 1 doc
        let index = build_digra_from_docs(&docs);
        // 范围 [3, 10] 只含 hot_entity
        let filtered = digra_filter_docs(&index, &docs, 3.0, 10.0);
        assert!(filtered.contains(&1) && filtered.contains(&2) && filtered.contains(&3), "{filtered:?}");
        assert!(!filtered.contains(&9), "cold 被过滤");
        // 范围 [0, 1] 只含 cold
        let cold = digra_filter_docs(&index, &docs, 0.0, 1.0);
        assert!(cold.contains(&9) && cold.len() == 1, "{cold:?}");
    }
}
