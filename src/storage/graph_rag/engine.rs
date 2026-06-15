//! GraphRAG Engine — 统一编排
//!
//! 搜索流程：
//!   1. 查询文本 → 实体抽取 → 种子实体
//!   2. 种子实体 → 语义涟漪扩散 → 扩展实体集
//!   3. 向量搜索 → 候选文档
//!   4. RRF 融合（文本 + 向量）
//!   5. 图感知重排序
//!   6. 返回增强结果

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::auto_embed::AutoEmbedManager;
use super::super::graph_stream::HourglassSketch;
use super::super::kg_reasoner::{KnowledgeGraph, Triple};
use super::super::vector::graph_gnn_rag::{DifferentiableRetriever, DigraIndex, GnnRagRetriever};
use super::super::vector::VectorStore;
use super::community::{detect_communities, Community};
use super::extractor::EntityExtractor;
use super::gnn_search;
use super::rerank::{graph_rerank, RerankConfig};
use super::ripple::{semantic_ripple, RippleConfig, RippleEntity};

/// GraphRAG 搜索结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRagResult {
    pub doc_id: u64,
    pub score: f64,
    pub entities: Vec<String>,
    pub communities: Vec<usize>,
    pub score_breakdown: ScoreBreakdown,
}

/// 分数分解
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub rrf_score: f64,
    pub graph_boost: f64,
    pub ripple_boost: f64,
}

/// GraphRAG 引擎
pub struct GraphRagEngine {
    kg: KnowledgeGraph,
    sketch: HourglassSketch,
    entity_vectors: VectorStore,
    doc_vectors: VectorStore,
    embed_manager: AutoEmbedManager,
    extractor: EntityExtractor,
    doc_entity_map: HashMap<u64, Vec<String>>,
    entity_doc_map: HashMap<String, Vec<u64>>,
    communities_cache: Vec<Community>,
    communities_dirty: bool,
    dim: usize,
    /// GNN 检索器（enable_gnn_rag 后初始化）
    gnn_retriever: Option<GnnRagRetriever>,
    /// 可微检索器（enable_gnn_rag 后初始化，从用户反馈学习）
    diff_retriever: Option<DifferentiableRetriever>,
    /// 动态图索引（enable_gnn_rag 后初始化，范围过滤搜索）
    digra_index: Option<DigraIndex>,
}

impl GraphRagEngine {
    pub fn new(dim: usize) -> Self {
        GraphRagEngine {
            kg: KnowledgeGraph::new(),
            sketch: HourglassSketch::with_default(),
            entity_vectors: VectorStore::new(dim),
            doc_vectors: VectorStore::new(dim),
            embed_manager: AutoEmbedManager::new_dummy(dim),
            extractor: EntityExtractor::with_default(),
            doc_entity_map: HashMap::new(),
            entity_doc_map: HashMap::new(),
            communities_cache: Vec::new(),
            communities_dirty: true,
            dim,
            gnn_retriever: None,
            diff_retriever: None,
            digra_index: None,
        }
    }

    pub fn set_embed_manager(&mut self, manager: AutoEmbedManager) {
        self.dim = manager.dimension().max(self.dim);
        self.embed_manager = manager;
    }

    /// GNN-RAG 是否已启用（F4: 供 executor 判断是否需要自动初始化）
    pub fn is_gnn_enabled(&self) -> bool {
        self.gnn_retriever.is_some()
    }

    /// 知识图谱中的实体数量（F4: 供 executor 判断是否达到自动启用阈值）
    pub fn entity_count(&self) -> usize {
        self.kg.entities().len()
    }

    /// 启用 GNN-RAG 增强：GNN 多跳推理 + D-RAG 可微检索 + DIGRA 动态图索引
    ///
    /// 从当前 KG 同步实体和关系到 GnnRagRetriever，
    /// 初始化 DifferentiableRetriever 和 DigraIndex。
    /// 启用后 search() 会增加 GNN 检索作为第三路 RRF 融合。
    pub fn enable_gnn_rag(&mut self, num_layers: usize) {
        // 生成实体 embedding（复用已有 embed_manager）
        let mut embeddings = HashMap::new();
        for entity in self.kg.entities() {
            embeddings.insert(entity.clone(), self.embed_manager.embed(&entity));
        }
        // 构建 GNN 检索器
        self.gnn_retriever = Some(gnn_search::build_gnn_from_kg(
            &self.kg,
            &embeddings,
            num_layers,
        ));
        // 初始化可微检索器（文档数决定采样维度）
        let doc_count = self.doc_entity_map.len();
        self.diff_retriever = Some(DifferentiableRetriever::new(doc_count));
        // 构建动态图索引
        self.digra_index = Some(gnn_search::build_digra_from_docs(&self.entity_doc_map));
    }

    /// 提交搜索反馈：用 D-RAG 可微检索器更新文档权重
    ///
    /// accepted=true 表示用户满意该结果，accepted=false 表示不满意。
    pub fn feedback_search(&mut self, result_doc_ids: &[u64], accepted: bool) {
        if let Some(ref mut diff) = self.diff_retriever {
            gnn_search::apply_diff_feedback(diff, result_doc_ids, accepted);
        }
    }

    /// 插入文档
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        let triples = self.extractor.extract(text, Some(doc_id));

        let entities = self.insert_triples_to_kg(&triples);
        self.vectorize_entities(&entities, doc_id);
        self.vectorize_doc(doc_id, text);

        self.doc_entity_map.insert(doc_id, entities);
        self.communities_dirty = true;
    }

    /// 将三元组插入知识图谱，返回唯一实体列表
    fn insert_triples_to_kg(
        &mut self,
        triples: &[super::extractor::ExtractedTriple],
    ) -> Vec<String> {
        let mut entities: Vec<String> = Vec::new();
        for triple in triples {
            self.kg.add_triple(Triple::new(
                &triple.subject,
                &triple.predicate,
                &triple.object,
            ));
            self.sketch.add_edge(&triple.subject, &triple.object, 1);

            if !entities.contains(&triple.subject) {
                entities.push(triple.subject.clone());
            }
            if !entities.contains(&triple.object) {
                entities.push(triple.object.clone());
            }
        }
        entities
    }

    /// 实体向量化
    fn vectorize_entities(&mut self, entities: &[String], doc_id: u64) {
        for entity in entities {
            let vec = self.embed_manager.embed(entity);
            if !vec.is_empty() {
                let eid = entity_hash(entity);
                self.entity_vectors.insert(eid, vec, Some(entity.clone()));
            }
            self.entity_doc_map
                .entry(entity.clone())
                .or_default()
                .push(doc_id);
        }
    }

    /// 文档向量化
    fn vectorize_doc(&mut self, doc_id: u64, text: &str) {
        let doc_vec = self.embed_manager.embed(text);
        if !doc_vec.is_empty() {
            self.doc_vectors.insert(doc_id, doc_vec, None);
        }
    }

    /// GraphRAG 搜索
    pub fn search(&mut self, query: &str, k: usize) -> Vec<GraphRagResult> {
        let seed_entities = self.extract_seed_entities(query);
        let (_ripple_entities, expanded_entities, ripple_scores) =
            self.expand_ripple(&seed_entities);

        // 向量搜索
        let query_vec = self.embed_manager.embed(query);
        let vector_results: Vec<(u64, f64)> = if !query_vec.is_empty() {
            self.doc_vectors
                .search(&query_vec, k * 3)
                .into_iter()
                .map(|r| (r.id, r.score as f64))
                .collect()
        } else {
            vec![]
        };

        // 实体匹配搜索
        let entity_results = self.entity_match_search(&expanded_entities, &ripple_scores);

        // RRF 融合
        let fused = super::super::bm25::reciprocal_rank_fusion(
            &entity_results
                .iter()
                .map(|&(id, score)| (id, score as f32))
                .collect::<Vec<_>>(),
            &vector_results
                .iter()
                .map(|&(id, score)| (id, score as f32))
                .collect::<Vec<_>>(),
            &super::super::bm25::RrfParams::default(),
        );

        // GNN 三路融合：如果 GNN 启用，将 GNN 检索结果作为第三路融合
        let fused = if let Some(ref gnn) = self.gnn_retriever {
            gnn_search::gnn_retrieve_and_fuse(gnn, &query_vec, &self.entity_doc_map, &fused, k)
        } else {
            fused
        };

        // DIGRA: 动态图索引范围过滤 — 排除文档关联过少的实体（图结构薄弱）
        let fused = if let Some(ref digra) = self.digra_index {
            let valid_docs =
                gnn_search::digra_filter_docs(digra, &self.entity_doc_map, 2.0, f64::MAX);
            fused
                .into_iter()
                .filter(|(id, _)| valid_docs.contains(id))
                .collect::<Vec<_>>()
        } else {
            fused
        };

        // 图感知重排序
        let communities = self.get_communities();
        let reranked = graph_rerank(
            &fused,
            &self.kg,
            &communities,
            &seed_entities,
            &self.doc_entity_map,
            &RerankConfig::default(),
        );

        // 构建最终结果
        let entity_community_map = build_entity_community_map(&communities);
        self.build_results(reranked, fused, &ripple_scores, &entity_community_map, k)
    }

    /// 从查询文本抽取种子实体
    fn extract_seed_entities(&self, query: &str) -> Vec<String> {
        let query_triples = self.extractor.extract(query, None);
        let mut seeds: Vec<String> = Vec::new();
        for triple in &query_triples {
            if !seeds.contains(&triple.subject) {
                seeds.push(triple.subject.clone());
            }
            if !seeds.contains(&triple.object) {
                seeds.push(triple.object.clone());
            }
        }
        if seeds.is_empty() {
            let tokens: Vec<&str> = query.split_whitespace().take(3).collect();
            seeds = tokens.iter().map(|t| t.to_lowercase()).collect();
        }
        seeds
    }

    /// 语义涟漪扩展
    fn expand_ripple(
        &self,
        seeds: &[String],
    ) -> (Vec<RippleEntity>, Vec<String>, HashMap<String, f64>) {
        let ripple = semantic_ripple(&self.kg, &self.sketch, seeds, &RippleConfig::default());
        let mut expanded = seeds.to_vec();
        for re in &ripple {
            if !expanded.contains(&re.entity) {
                expanded.push(re.entity.clone());
            }
        }
        let scores: HashMap<String, f64> = ripple
            .iter()
            .map(|r| (r.entity.clone(), r.ripple_score))
            .collect();
        (ripple, expanded, scores)
    }

    /// 实体匹配搜索
    fn entity_match_search(
        &self,
        entities: &[String],
        ripple_scores: &HashMap<String, f64>,
    ) -> Vec<(u64, f64)> {
        let mut scores: HashMap<u64, f64> = HashMap::new();
        for entity in entities {
            if let Some(doc_ids) = self.entity_doc_map.get(entity) {
                let ripple = ripple_scores.get(entity).copied().unwrap_or(0.5);
                for &doc_id in doc_ids {
                    *scores.entry(doc_id).or_insert(0.0) += ripple;
                }
            }
        }
        scores.into_iter().collect()
    }

    /// 构建最终结果
    fn build_results(
        &self,
        reranked: Vec<(u64, f64)>,
        fused: Vec<(u64, f64)>,
        ripple_scores: &HashMap<String, f64>,
        entity_community_map: &HashMap<String, usize>,
        k: usize,
    ) -> Vec<GraphRagResult> {
        reranked
            .into_iter()
            .take(k)
            .map(|(doc_id, score)| {
                let doc_entities = self
                    .doc_entity_map
                    .get(&doc_id)
                    .cloned()
                    .unwrap_or_default();
                let doc_communities: Vec<usize> = doc_entities
                    .iter()
                    .filter_map(|e| entity_community_map.get(e).copied())
                    .collect();

                let rrf_base = fused
                    .iter()
                    .find(|(id, _)| *id == doc_id)
                    .map(|&(_, s)| s)
                    .unwrap_or(0.0);
                let graph_boost = score - rrf_base;
                let ripple_boost: f64 = doc_entities
                    .iter()
                    .map(|e| ripple_scores.get(e).copied().unwrap_or(0.0))
                    .sum();

                GraphRagResult {
                    doc_id,
                    score,
                    entities: doc_entities,
                    communities: doc_communities,
                    score_breakdown: ScoreBreakdown {
                        rrf_score: rrf_base,
                        graph_boost,
                        ripple_boost,
                    },
                }
            })
            .collect()
    }

    pub fn get_communities(&mut self) -> Vec<Community> {
        if self.communities_dirty {
            self.communities_cache = detect_communities(&self.kg);
            self.communities_dirty = false;
        }
        self.communities_cache.clone()
    }

    pub fn kg_stats(&self) -> super::super::kg_reasoner::KgStats {
        self.kg.stats()
    }

    pub fn hotspot_stats(&self) -> (u64, usize) {
        (self.sketch.edge_count(), self.sketch.node_count())
    }

    pub fn doc_count(&self) -> usize {
        self.doc_entity_map.len()
    }

    pub fn ripple_search(&self, seeds: &[String], config: &RippleConfig) -> Vec<RippleEntity> {
        semantic_ripple(&self.kg, &self.sketch, seeds, config)
    }

    pub fn entity_docs(&self, entity: &str) -> Vec<u64> {
        self.entity_doc_map.get(entity).cloned().unwrap_or_default()
    }

    pub fn all_entities(&self) -> Vec<String> {
        self.entity_doc_map.keys().cloned().collect()
    }
}

/// 实体名哈希为 u64 ID（用于向量存储）
pub(crate) fn entity_hash(entity: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in entity.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash | (1u64 << 63)
}

/// 构建实体 → 社区映射
pub(crate) fn build_entity_community_map(communities: &[Community]) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for comm in communities {
        for member in &comm.members {
            map.insert(member.clone(), comm.id);
        }
    }
    map
}

/// 构建 GraphRAG 搜索响应
pub fn build_graph_rag_search_response(results: &[GraphRagResult]) -> serde_json::Value {
    json!({
        "action": "graph_rag_search",
        "count": results.len(),
        "results": results.iter().map(|r| json!({
            "doc_id": r.doc_id,
            "score": (r.score * 1000.0).round() / 1000.0,
            "entities": r.entities,
            "communities": r.communities,
        })).collect::<Vec<_>>(),
    })
}

/// 构建社区列表响应
pub fn build_communities_response(communities: &[Community]) -> serde_json::Value {
    json!({
        "action": "graph_rag_communities",
        "count": communities.len(),
        "communities": communities.iter().map(|c| json!({
            "id": c.id,
            "size": c.members.len(),
            "summary": c.summary_entity,
            "modularity": (c.modularity * 1000.0).round() / 1000.0,
        })).collect::<Vec<_>>(),
    })
}
