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

        let entities = self.insert_triples_to_kg(&triples);
        self.vectorize_entities(&entities, doc_id)?;
        self.vectorize_doc(doc_id, text)?;

        self.doc_entity_map.insert(doc_id, entities);
        // B34: 使用线程安全的 mark_communities_dirty 方法
        self.mark_communities_dirty();
        Ok(triples)
    }

    /// 将三元组插入知识图谱，返回唯一实体列表
    pub(crate) fn insert_triples_to_kg(&mut self, triples: &[ExtractedTriple]) -> Vec<String> {
        let mut entities: Vec<String> = Vec::new();
        let mut kg = self.kg.write().unwrap();
        for triple in triples {
            kg.add_triple(Triple::new(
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
