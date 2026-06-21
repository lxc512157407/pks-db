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

    let mut reranked: Vec<(u64, f64)> = results
        .iter()
        .map(|&(id, score)| {
            let boost = calc_doc_boost(
                id,
                kg,
                &entity_community,
                &query_communities,
                query_entities,
                doc_entity_map,
                config,
            );
            (id, score + boost)
        })
        .collect();

    reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    reranked
}

/// 计算单个文档的 boost 分数
#[allow(clippy::too_many_arguments)]
fn calc_doc_boost(
    doc_id: u64,
    kg: &KnowledgeGraph,
    entity_community: &HashMap<&str, usize>,
    query_communities: &HashSet<usize>,
    query_entities: &[String],
    doc_entity_map: &HashMap<u64, Vec<String>>,
    config: &RerankConfig,
) -> f64 {
    let doc_entities = match doc_entity_map.get(&doc_id) {
        Some(e) => e,
        None => return 0.0,
    };

    let mut boost = 0.0;
    for entity in doc_entities {
        // 社区匹配
        if let Some(&comm_id) = entity_community.get(entity.as_str()) {
            if query_communities.contains(&comm_id) {
                boost += config.community_boost;
            }
        }

        // 连接度
        let degree = kg
            .all_triples()
            .iter()
            .filter(|t| t.subject == *entity || t.object == *entity)
            .count();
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

        for triple in kg.all_triples() {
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
