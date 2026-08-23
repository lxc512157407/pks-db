//! GraphRAG Engine — 搜索辅助方法与统计访问器
//!
//! 从 engine.rs 拆出：
//!   - 种子实体抽取 / 涟漪扩展 / 实体匹配（search 的私有辅助）
//!   - 统计与查询访问器（kg_stats / hotspot_stats / doc_count 等）
//!
//! 设计说明：search() 的内部辅助方法使用 `pub(super)` 可见性，
//! 因为 Rust 的分散 impl 跨文件时，私有方法仅对定义模块可见。
//! 标记为 `pub(super)` 让父模块 graph_rag（含 engine 子模块）可调用。

use std::collections::HashMap;

use super::engine::GraphRagEngine;
use super::ripple::{RippleConfig, RippleEntity, semantic_ripple};

impl GraphRagEngine {
    /// 从查询文本抽取种子实体
    pub(super) fn extract_seed_entities(&self, query: &str) -> Vec<String> {
        let query_triples = self.extractor.extract(query, None);
        // BATCH4-🔴-5 修复：原用 Vec::contains O(n²) 去重，改用 HashSet O(1)。
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut seeds: Vec<String> = Vec::new();
        for triple in &query_triples {
            if seen.insert(triple.subject.clone()) {
                seeds.push(triple.subject.clone());
            }
            if seen.insert(triple.object.clone()) {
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
    pub(super) fn expand_ripple(
        &self,
        seeds: &[String],
    ) -> (Vec<RippleEntity>, Vec<String>, HashMap<String, f64>) {
        let ripple = semantic_ripple(
            &self.kg.read().unwrap(),
            &self.sketch,
            seeds,
            &RippleConfig::default(),
        );
        // BATCH4-🔴-5 修复：同 extract_seed_entities，用 HashSet 去重。
        let mut seen: std::collections::HashSet<&str> = seeds.iter().map(|s| s.as_str()).collect();
        let mut expanded = seeds.to_vec();
        for re in &ripple {
            if seen.insert(re.entity.as_str()) {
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
    pub(super) fn entity_match_search(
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

    /// 知识图谱统计信息
    pub fn kg_stats(&self) -> super::super::kg_reasoner::KgStats {
        self.kg.read().unwrap().stats()
    }

    /// 热点草图统计：(边数, 节点数)
    pub fn hotspot_stats(&self) -> (u64, usize) {
        (self.sketch.edge_count(), self.sketch.node_count())
    }

    /// 已索引的文档数量
    pub fn doc_count(&self) -> usize {
        self.doc_entity_map.len()
    }

    /// 基于种子实体的涟漪搜索（自定义配置）
    pub fn ripple_search(&self, seeds: &[String], config: &RippleConfig) -> Vec<RippleEntity> {
        semantic_ripple(&self.kg.read().unwrap(), &self.sketch, seeds, config)
    }

    /// 查询实体关联的文档 ID 列表
    pub fn entity_docs(&self, entity: &str) -> Vec<u64> {
        self.entity_doc_map.get(entity).cloned().unwrap_or_default()
    }

    /// 返回所有已索引实体名
    pub fn all_entities(&self) -> Vec<String> {
        self.entity_doc_map.keys().cloned().collect()
    }
}
