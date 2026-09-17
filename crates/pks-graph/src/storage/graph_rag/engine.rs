//! GraphRAG Engine — 统一编排
//!
//! 搜索流程：
//!   1. 查询文本 → 实体抽取 → 种子实体
//!   2. 种子实体 → 语义涟漪扩散 → 扩展实体集
//!   3. 向量搜索 → 候选文档
//!   4. RRF 融合（文本 + 向量）
//!   5. 图感知重排序
//!   6. 返回增强结果
//!
//! 实现成熟度: [Partial]

use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::super::auto_embed::AutoEmbedManager;
use super::super::graph_stream::HourglassSketch;
use super::super::kg_reasoner::KnowledgeGraph;
use pks_vector::vector::VectorStore;
use pks_vector::vector::graph_gnn_rag::{DifferentiableRetriever, DigraIndex, GnnRagRetriever};
use super::community::{Community, detect_communities};
use super::extractor::EntityExtractor;
use super::gnn_search;
use super::rerank::{RerankConfig, graph_rerank};
use crate::error::PksResult;
// 注：ripple（semantic_ripple / RippleConfig / RippleEntity）已随辅助方法迁至 engine_helpers.rs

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

/// GraphRagEngine
///
/// B34: communities_cache 使用 Mutex 实现内部可变性，
/// 使 search() 方法可以在 &self 下惰性更新社区缓存，
/// 从而允许调用方使用读锁而非写锁。
///
/// B89: 并发模型说明 — `search` 方法签名为 `&mut self`，但内部通过 Mutex
/// 实现"读锁下的惰性更新"。这是有意的设计：调用方持有 `Arc<RwLock<GraphRagEngine>>`，
/// 写锁路径用于惰性重建社区缓存，读锁路径用于纯查询。两个 Mutex 字段
/// (`communities_cache`/`communities_dirty`) 确保写锁下也不会与其他读者竞争。
/// 若未来移除 `&mut self` 要求，需确保所有字段都通过 Mutex/RwLock 保护。
pub struct GraphRagEngine {
    /// KG 图数据——修复双图漂移：改为 Arc<RwLock<KnowledgeGraph>>，
    /// 与 KgManager 共享同一份图数据（不再内嵌私有副本）。
    ///
    /// `None` = 兼容旧路径（new() 时创建私有副本，向后兼容）；
    /// `Some` = 共享模式（with_shared_kg() 注入，读写同一份 KG）。
    pub(crate) kg: Arc<RwLock<KnowledgeGraph>>,
    pub(crate) sketch: HourglassSketch,
    pub(crate) entity_vectors: VectorStore,
    pub(crate) doc_vectors: VectorStore,
    pub(crate) embed_manager: AutoEmbedManager,
    pub(crate) extractor: EntityExtractor,
    pub(crate) doc_entity_map: HashMap<u64, Vec<String>>,
    pub(crate) entity_doc_map: HashMap<String, Vec<u64>>,
    /// B34: 使用 Mutex 实现线程安全的内部可变性
    communities_cache: Mutex<Vec<Community>>,
    communities_dirty: Mutex<bool>,
    pub(crate) dim: usize,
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
            // 修复双图漂移：new() 仍创建独立 KG（向后兼容），
            // 生产路径用 with_shared_kg() 注入共享实例
            kg: Arc::new(RwLock::new(KnowledgeGraph::new())),
            sketch: HourglassSketch::with_default(),
            entity_vectors: VectorStore::new(dim),
            doc_vectors: VectorStore::new(dim),
            embed_manager: AutoEmbedManager::new_dummy(dim),
            extractor: EntityExtractor::with_default(),
            doc_entity_map: HashMap::new(),
            entity_doc_map: HashMap::new(),
            communities_cache: Mutex::new(Vec::new()),
            communities_dirty: Mutex::new(true),
            dim,
            gnn_retriever: None,
            diff_retriever: None,
            digra_index: None,
        }
    }

    /// 修复双图漂移：注入共享 KG 实例（与 KgManager 共享同一份图数据）
    ///
    /// 生产路径应使用此构造方法，确保 GraphRagEngine 的 RAG 检索
    /// 能看到 kg_ops 写入的三元组（不再有私有副本导致的数据漂移）。
    pub fn with_shared_kg(dim: usize, kg: Arc<RwLock<KnowledgeGraph>>) -> Self {
        GraphRagEngine {
            kg,
            sketch: HourglassSketch::with_default(),
            entity_vectors: VectorStore::new(dim),
            doc_vectors: VectorStore::new(dim),
            embed_manager: AutoEmbedManager::new_dummy(dim),
            extractor: EntityExtractor::with_default(),
            doc_entity_map: HashMap::new(),
            entity_doc_map: HashMap::new(),
            communities_cache: Mutex::new(Vec::new()),
            communities_dirty: Mutex::new(true),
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
        self.kg.read().unwrap().entities().len()
    }

    /// 启用 GNN-RAG 增强：GNN 多跳推理 + D-RAG 可微检索 + DIGRA 动态图索引
    ///
    /// 从当前 KG 同步实体和关系到 GnnRagRetriever，
    /// 初始化 DifferentiableRetriever 和 DigraIndex。
    /// 启用后 search() 会增加 GNN 检索作为第三路 RRF 融合。
    pub fn enable_gnn_rag(&mut self, num_layers: usize) -> PksResult<()> {
        // BATCH13-🔴-2 修复：释放读锁后再做 GNN 构建，避免长时间阻塞写操作
        // 旧实现持锁贯穿 build_gnn_from_kg（含 embedding + GNN 消息传递），会阻塞所有并发写。
        // 现在改为：在锁内克隆必要的 owned 数据（实体集 + 三元组），立即释放锁，再做耗时构建。
        let (entities, triples) = {
            let kg_guard = self.kg.read().unwrap();
            // entities() 返回 BTreeSet<String>，all_triples() 返回 Vec<Triple>，均为 owned 克隆
            (kg_guard.entities(), kg_guard.all_triples())
        }; // 读锁在此处作用域结束时释放

        // 生成实体 embedding（复用已有 embed_manager）— 不再持有 KG 读锁
        let mut embeddings = HashMap::new();
        for entity in &entities {
            embeddings.insert(entity.clone(), self.embed_manager.embed(entity)?);
        }
        // 构建 GNN 检索器（耗时：GNN 消息传递）— 不再持有 KG 读锁
        self.gnn_retriever = Some(gnn_search::build_gnn_from_kg(
            &entities,
            &triples,
            &embeddings,
            num_layers,
        ));
        // 初始化可微检索器（文档数决定采样维度）
        let doc_count = self.doc_entity_map.len();
        self.diff_retriever = Some(DifferentiableRetriever::new(doc_count));
        // 构建动态图索引
        self.digra_index = Some(gnn_search::build_digra_from_docs(&self.entity_doc_map));
        Ok(())
    }

    /// 提交搜索反馈：用 D-RAG 可微检索器更新文档权重
    ///
    /// accepted=true 表示用户满意该结果，accepted=false 表示不满意。
    pub fn feedback_search(&mut self, result_doc_ids: &[u64], accepted: bool) {
        if let Some(ref mut diff) = self.diff_retriever {
            gnn_search::apply_diff_feedback(diff, result_doc_ids, accepted);
        }
    }

    // 注：insert_doc / insert_triples_to_kg / vectorize_entities / vectorize_doc
    // 已拆至 engine_insert.rs

    /// GraphRAG 搜索
    pub fn search(&mut self, query: &str, k: usize) -> PksResult<Vec<GraphRagResult>> {
        let seed_entities = self.extract_seed_entities(query);
        let (_ripple_entities, expanded_entities, ripple_scores) =
            self.expand_ripple(&seed_entities);

        // 向量搜索
        let query_vec = self.embed_manager.embed(query)?;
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
        let fused = pks_fulltext::bm25::reciprocal_rank_fusion(
            &entity_results
                .iter()
                .map(|&(id, score)| (id, score as f32))
                .collect::<Vec<_>>(),
            &vector_results
                .iter()
                .map(|&(id, score)| (id, score as f32))
                .collect::<Vec<_>>(),
            &pks_fulltext::bm25::RrfParams::default(),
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
        let kg_guard = self.kg.read().unwrap();
        let reranked = graph_rerank(
            &fused,
            &kg_guard,
            &communities,
            &seed_entities,
            &self.doc_entity_map,
            &RerankConfig::default(),
        );
        drop(kg_guard);

        // 构建最终结果
        let entity_community_map = super::engine_build::build_entity_community_map(&communities);
        Ok(self.build_results(reranked, fused, &ripple_scores, &entity_community_map, k))
    }

    // 注：extract_seed_entities / expand_ripple / entity_match_search 已拆至 engine_helpers.rs
    // 注：build_results 已拆至 engine_build.rs

    /// 获取社区缓存（惰性更新）
    ///
    /// B34: 使用 Mutex 实现内部可变性，使 search() 可在 &self 下调用
    pub fn get_communities(&self) -> Vec<Community> {
        let mut dirty = self
            .communities_dirty
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *dirty {
            let mut cache = self
                .communities_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *cache = detect_communities(&self.kg.read().unwrap());
            *dirty = false;
        }
        self.communities_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 标记社区缓存需要更新（B34: 线程安全）
    pub fn mark_communities_dirty(&self) {
        let mut dirty = self
            .communities_dirty
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *dirty = true;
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

// 注：build_entity_community_map / build_graph_rag_search_response / build_communities_response
// 已拆至 engine_build.rs

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::storage::kg_reasoner::Triple;

    /// new：初始状态干净
    #[test]
    fn new_engine_initial_state() {
        let e = GraphRagEngine::new(64);
        assert_eq!(e.entity_count(), 0);
        assert!(!e.is_gnn_enabled());
        assert!(e.get_communities().is_empty());
    }

    /// with_shared_kg：注入共享 KG 后 entity_count 反映共享实例
    #[test]
    fn shared_kg_constructor_shares_data() {
        let kg = Arc::new(RwLock::new(KnowledgeGraph::new()));
        {
            let mut g = kg.write().unwrap();
            // 直接加一个实体（经三元组写入）
            g.add_triple(Triple::new("alice", "knows", "bob"));
        }
        let e = GraphRagEngine::with_shared_kg(64, kg.clone());
        assert!(e.entity_count() >= 2, "alice+bob 可见（共享而非私有副本）");
    }

    /// insert_doc → entity_count / search 端到端（dummy embed）
    #[test]
    fn insert_doc_then_search_roundtrip() {
        let mut e = GraphRagEngine::new(64);
        let triples = e.insert_doc(1, "Alice knows Bob. Bob knows Charlie.").unwrap();
        assert!(!triples.is_empty(), "抽取到三元组");
        assert!(e.entity_count() >= 2, "KG 有实体");
        // 搜索不 panic、返回 ≤k 条结果
        let results = e.search("Alice", 3).unwrap();
        assert!(results.len() <= 3);
    }

    /// enable_gnn_rag：开关翻转 + 二次启用幂等
    #[test]
    fn enable_gnn_rag_toggles_flag() {
        let mut e = GraphRagEngine::new(8);
        e.insert_doc(1, "Alice knows Bob.").unwrap();
        assert!(!e.is_gnn_enabled());
        e.enable_gnn_rag(2).unwrap();
        assert!(e.is_gnn_enabled());
        // 再启用一次（覆盖路径）不 panic
        e.enable_gnn_rag(2).unwrap();
        assert!(e.is_gnn_enabled());
        // GNN 后 search 仍可用
        let _ = e.search("Alice", 2).unwrap();
    }

    /// feedback_search：未启用 GNN 时 no-op、启用后不 panic
    #[test]
    fn feedback_search_safe_paths() {
        let mut e = GraphRagEngine::new(8);
        e.insert_doc(1, "Alice knows Bob.").unwrap();
        // 未启用 diff_retriever：静默 no-op
        e.feedback_search(&[1], true);
        e.enable_gnn_rag(2).unwrap();
        e.feedback_search(&[1], false);
        e.feedback_search(&[1, 2, 3], true);
    }

    /// set_embed_manager：维度取 max（不缩回）
    #[test]
    fn set_embed_manager_keeps_max_dim() {
        let mut e = GraphRagEngine::new(128);
        let small = AutoEmbedManager::new_dummy(64);
        e.set_embed_manager(small);
        assert_eq!(e.dim, 128, "小维度 manager 不缩回");
        let big = AutoEmbedManager::new_dummy(256);
        e.set_embed_manager(big);
        assert_eq!(e.dim, 256, "大维度 manager 生效");
    }

    /// mark_communities_dirty：脏标记后 get_communities 重算
    #[test]
    fn communities_dirty_marking() {
        let mut e = GraphRagEngine::new(64);
        e.insert_doc(1, "Alice knows Bob. Bob knows Charlie.").unwrap();
        let c1 = e.get_communities();
        // 无新数据时重算结果一致（不 panic）
        e.mark_communities_dirty();
        let c2 = e.get_communities();
        assert_eq!(c1.len(), c2.len(), "同数据重算社区数一致");
    }
}
