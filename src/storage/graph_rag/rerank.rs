//! 图感知重排序 (Graph-Aware Reranking)
//!
//! 输入：RRF 融合结果 + 知识图谱 + 社区
//! 输出：重排序后的结果
//!
//! 增强因素：
//!   1. 社区匹配：文档实体与查询实体在同一社区 → boost
//!   2. 连接度：高连接度的实体更可靠 → log(degree+1) boost
//!   3. 路径验证：查询实体与文档实体间有短路径 → boost
//!
//! 实现成熟度: [Partial]

use std::collections::{HashMap, HashSet, VecDeque};

use super::super::kg_reasoner::KnowledgeGraph;
use super::community::Community;

/// 重排序配置
#[derive(Debug, Clone)]
pub struct RerankConfig {
    /// 社区匹配加成
    pub community_boost: f64,
    /// 连接度加成（log(degree + 1) * factor）
    pub degree_boost: f64,
    /// 路径验证加成（实体间有路径时 boost）
    pub path_boost: f64,
    /// 最大路径验证深度
    pub max_path_depth: usize,
}

impl Default for RerankConfig {
    fn default() -> Self {
        RerankConfig {
            community_boost: 0.3,
            degree_boost: 0.1,
            path_boost: 0.2,
            max_path_depth: 3,
        }
    }
}

/// 图谱重排序上下文：聚合 calc_doc_boost 所需的图谱与社区相关入参。
///
/// 由 graph_rerank 在入口处一次性构建，避免逐文档传递散参。
pub(crate) struct RerankContext<'a> {
    /// 知识图谱（用于连接度与路径验证）
    pub kg: &'a KnowledgeGraph,
    /// 实体 → 社区 ID 映射
    pub entity_community: &'a HashMap<&'a str, usize>,
    /// 查询实体所属社区集合
    pub query_communities: &'a HashSet<usize>,
    /// 查询实体列表
    pub query_entities: &'a [String],
    /// 文档 → 实体列表映射
    pub doc_entity_map: &'a HashMap<u64, Vec<String>>,
    /// 重排序配置
    pub config: &'a RerankConfig,
}

/// 图感知重排序
pub fn graph_rerank(
    results: &[(u64, f64)],
    kg: &KnowledgeGraph,
    communities: &[Community],
    query_entities: &[String],
    doc_entity_map: &HashMap<u64, Vec<String>>,
    config: &RerankConfig,
) -> Vec<(u64, f64)> {
    let entity_community = build_entity_community_map(communities);
    let query_communities: HashSet<usize> = query_entities
        .iter()
        .filter_map(|e| entity_community.get(e.as_str()).copied())
        .collect();

    let ctx = RerankContext {
        kg,
        entity_community: &entity_community,
        query_communities: &query_communities,
        query_entities,
        doc_entity_map,
        config,
    };

    let mut reranked: Vec<(u64, f64)> = results
        .iter()
        .map(|&(id, score)| {
            let boost = calc_doc_boost(id, &ctx);
            (id, score + boost)
        })
        .collect();

    reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    reranked
}

/// 计算单个文档的 boost 分数
fn calc_doc_boost(doc_id: u64, ctx: &RerankContext<'_>) -> f64 {
    let kg = ctx.kg;
    let entity_community = ctx.entity_community;
    let query_communities = ctx.query_communities;
    let query_entities = ctx.query_entities;
    let doc_entity_map = ctx.doc_entity_map;
    let config = ctx.config;
    let doc_entities = match doc_entity_map.get(&doc_id) {
        Some(e) => e,
        None => return 0.0,
    };

    let mut boost = 0.0;
    for entity in doc_entities {
        // 社区匹配
        if let Some(&comm_id) = entity_community.get(entity.as_str())
            && query_communities.contains(&comm_id)
        {
            boost += config.community_boost;
        }

        // 连接度 — O(1) 索引查询，无需 Vec 分配
        let degree = kg.degree(entity);
        if degree > 0 {
            boost += config.degree_boost * (degree as f64 + 1.0).ln();
        }
    }

    // 路径验证
    for qe in query_entities {
        for de in doc_entities {
            if qe != de && has_path(kg, qe, de, config.max_path_depth) {
                boost += config.path_boost;
            }
        }
    }

    boost
}

/// 构建实体 → 社区映射
fn build_entity_community_map(communities: &[Community]) -> HashMap<&str, usize> {
    let mut map = HashMap::new();
    for comm in communities {
        for member in &comm.members {
            map.insert(member.as_str(), comm.id);
        }
    }
    map
}

/// BFS 检查两实体间是否存在路径
pub(crate) fn has_path(kg: &KnowledgeGraph, start: &str, target: &str, max_depth: usize) -> bool {
    if start == target {
        return true;
    }

    let mut visited = HashSet::new();
    visited.insert(start.to_string());
    let mut queue = VecDeque::new();
    queue.push_back((start.to_string(), 0usize));

    while let Some((entity, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }

        // 走邻居索引，避免每层 BFS 都对全图谱做 O(N) 扫描
        for triple in kg.find_neighbors(&entity) {
            let neighbor = if triple.subject == entity {
                triple.object.clone()
            } else if triple.object == entity {
                triple.subject.clone()
            } else {
                continue;
            };

            if neighbor == target {
                return true;
            }

            if visited.insert(neighbor.clone()) {
                queue.push_back((neighbor, depth + 1));
            }
        }
    }

    false
}

#[cfg(test)]
#[path = "rerank_tests.rs"]
mod tests;
