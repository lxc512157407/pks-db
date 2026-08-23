//! GraphRAG Engine — 结果构建与响应序列化
//!
//! 从 engine.rs 拆出：build_results + build_entity_community_map + 响应构建函数
//!
//! 实现成熟度: [Partial]

use std::collections::HashMap;

use serde_json::json;

use super::community::Community;
use super::engine::{GraphRagEngine, GraphRagResult, ScoreBreakdown};

impl GraphRagEngine {
    /// 构建最终结果
    pub(crate) fn build_results(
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
