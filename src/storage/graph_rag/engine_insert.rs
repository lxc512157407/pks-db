//! GraphRAG Engine — 文档插入逻辑
//!
//! 从 engine.rs 拆出：insert_doc + 三元组插入 + 实体/文档向量化
//!
//! 实现成熟度: [Partial]

use super::super::kg_reasoner::Triple;
use super::engine::GraphRagEngine;
use super::extractor::ExtractedTriple;
use crate::error::PksResult;

impl GraphRagEngine {
    /// 插入文档，返回已抽取的三元组（供调用方写入外部 KG 存储）
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) -> PksResult<Vec<ExtractedTriple>> {
        let triples = self.extractor.extract(text, Some(doc_id));

        // BATCH4-🔴-9 修复：先做可能失败的向量化，成功后再写 KG。
        // 原顺序：insert_triples_to_kg → vectorize_entities → vectorize_doc，
        // 若 vectorize 失败，KG 已写入但向量缺失 → 数据不一致。
        // 现在先 vectorize_doc（最可能失败的步骤，涉及 embed_manager 网络/模型），
        // 全部成功后再 insert_triples_to_kg + doc_entity_map。

        // 1. 先向量化文档（可能失败）
        self.vectorize_doc(doc_id, text)?;

        // 2. 抽取实体并预向量化
        let entities = self.extract_unique_entities(&triples);
        self.vectorize_entities(&entities, doc_id)?;

        // 3. 向量全部就绪后才写 KG
        self.insert_triples_to_kg(&triples);
        self.doc_entity_map.insert(doc_id, entities);
        // B34: 使用线程安全的 mark_communities_dirty 方法
        self.mark_communities_dirty();
        Ok(triples)
    }

    /// 从三元组提取唯一实体列表（不写 KG）
    fn extract_unique_entities(&self, triples: &[ExtractedTriple]) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut entities: Vec<String> = Vec::new();
        for triple in triples {
            if seen.insert(triple.subject.clone()) {
                entities.push(triple.subject.clone());
            }
            if seen.insert(triple.object.clone()) {
                entities.push(triple.object.clone());
            }
        }
        entities
    }

    /// 将三元组插入知识图谱
    pub(crate) fn insert_triples_to_kg(&mut self, triples: &[ExtractedTriple]) {
        let mut kg = self.kg.write().unwrap();
        for triple in triples {
            kg.add_triple(Triple::new(
                &triple.subject,
                &triple.predicate,
                &triple.object,
            ));
            self.sketch.add_edge(&triple.subject, &triple.object, 1);
        }
    }

    /// 实体向量化
    pub(crate) fn vectorize_entities(&mut self, entities: &[String], doc_id: u64) -> PksResult<()> {
        for entity in entities {
            let vec = self.embed_manager.embed(entity)?;
            if !vec.is_empty() {
                let eid = super::engine::entity_hash(entity);
                self.entity_vectors.insert(eid, vec, Some(entity.clone()));
            }
            self.entity_doc_map
                .entry(entity.clone())
                .or_default()
                .push(doc_id);
        }
        Ok(())
    }

    /// 文档向量化
    pub(crate) fn vectorize_doc(&mut self, doc_id: u64, text: &str) -> PksResult<()> {
        let doc_vec = self.embed_manager.embed(text)?;
        if !doc_vec.is_empty() {
            self.doc_vectors.insert(doc_id, doc_vec, None);
        }
        Ok(())
    }
}
