//! 社区发现（简化 Louvain）
//!
//! 基于模块度优化的贪心算法：
//!   1. 每个实体初始为一个社区
//!   2. 迭代：尝试将实体移到相邻社区，计算模块度增益
//!   3. 重复直到无改善
//!
//! 实现成熟度: [Partial]

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::super::kg_reasoner::KnowledgeGraph;

/// 社区信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Community {
    /// 社区 ID
    pub id: usize,
    /// 社区内的实体列表
    pub members: Vec<String>,
    /// 社区模块度贡献
    pub modularity: f64,
    /// 社区摘要（最重要的实体）
    pub summary_entity: String,
}

/// 简化 Louvain 社区发现
pub fn detect_communities(kg: &KnowledgeGraph) -> Vec<Community> {
    let entities: Vec<String> = kg.entities().into_iter().collect();
    if entities.is_empty() {
        return vec![];
    }

    let (adjacency, entity_idx, total_edges) = build_adjacency(kg, &entities);
    if total_edges == 0.0 {
        return entities
            .into_iter()
            .enumerate()
            .map(|(id, e)| Community {
                id,
                members: vec![e],
                modularity: 0.0,
                summary_entity: String::new(),
            })
            .collect();
    }

    let n = entities.len();
    let mut community_of: Vec<usize> = (0..n).collect();
    let mut communities: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    // 迭代优化（最多 10 轮）
    for _ in 0..10 {
        let improved = optimize_round(
            &entities,
            &adjacency,
            &entity_idx,
            total_edges,
            n,
            &mut community_of,
            &mut communities,
        );
        if !improved {
            break;
        }
    }

    build_result(
        &entities,
        &CommunityGraph {
            adjacency: &adjacency,
            entity_idx: &entity_idx,
            community_of: &community_of,
            communities: &communities,
            total_edges,
            n,
        },
    )
}

/// 建立邻接表和索引
fn build_adjacency(
    kg: &KnowledgeGraph,
    entities: &[String],
) -> (
    HashMap<String, HashSet<String>>,
    HashMap<String, usize>,
    f64,
) {
    let entity_set: HashSet<&str> = entities.iter().map(|s| s.as_str()).collect();
    let mut adjacency: HashMap<String, HashSet<String>> = HashMap::new();
    // 建邻接表必须遍历全部三元组；顺手计数，避免下面再调一次 all_triples() 求总边数
    let mut triples_count: usize = 0;
    for triple in kg.all_triples() {
        triples_count += 1;
        if entity_set.contains(triple.subject.as_str())
            && entity_set.contains(triple.object.as_str())
        {
            adjacency
                .entry(triple.subject.clone())
                .or_default()
                .insert(triple.object.clone());
            adjacency
                .entry(triple.object.clone())
                .or_default()
                .insert(triple.subject.clone());
        }
    }

    let entity_idx: HashMap<String, usize> = entities
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i))
        .collect();

    let total_edges: f64 = triples_count as f64 / 2.0;
    (adjacency, entity_idx, total_edges)
}

/// 单轮优化：尝试移动每个实体到更好的社区
fn optimize_round(
    entities: &[String],
    adjacency: &HashMap<String, HashSet<String>>,
    entity_idx: &HashMap<String, usize>,
    _total_edges: f64,
    n: usize,
    community_of: &mut [usize],
    communities: &mut [Vec<usize>],
) -> bool {
    let mut improved = false;

    for i in 0..n {
        let entity_name = &entities[i];
        let current_comm = community_of[i];

        let neighbors: Vec<usize> = adjacency
            .get(entity_name)
            .map(|adj| {
                adj.iter()
                    .filter_map(|nb| entity_idx.get(nb).copied())
                    .collect()
            })
            .unwrap_or_default();

        if neighbors.is_empty() {
            continue;
        }

        let best = find_best_community(&neighbors, community_of, current_comm);
        if best != current_comm {
            communities[current_comm].retain(|&x| x != i);
            communities[best].push(i);
            community_of[i] = best;
            improved = true;
        }
    }

    improved
}

/// 寻找最优目标社区
fn find_best_community(neighbors: &[usize], community_of: &[usize], current_comm: usize) -> usize {
    let mut neighbor_comm_counts: HashMap<usize, usize> = HashMap::new();
    for &nb_idx in neighbors {
        let nb_comm = community_of[nb_idx];
        *neighbor_comm_counts.entry(nb_comm).or_insert(0) += 1;
    }

    let current_internal: f64 = neighbors
        .iter()
        .filter(|&&nb| community_of[nb] == current_comm)
        .count() as f64;

    let mut best_comm = current_comm;
    let mut best_gain = 0.0;

    for (&target_comm, count) in &neighbor_comm_counts {
        if target_comm == current_comm {
            continue;
        }
        let gain = *count as f64 - current_internal;
        if gain > best_gain {
            best_gain = gain;
            best_comm = target_comm;
        }
    }

    best_comm
}

/// 社区结果构建所需的结构数据
#[derive(Copy, Clone)]
struct CommunityGraph<'a> {
    adjacency: &'a HashMap<String, HashSet<String>>,
    entity_idx: &'a HashMap<String, usize>,
    community_of: &'a [usize],
    communities: &'a [Vec<usize>],
    total_edges: f64,
    n: usize,
}

/// 构建最终社区结果
fn build_result(entities: &[String], graph: &CommunityGraph) -> Vec<Community> {
    let CommunityGraph {
        adjacency,
        entity_idx,
        community_of,
        communities,
        total_edges,
        n,
    } = *graph;
    let mut result = Vec::new();
    let mut comm_id = 0;

    for members in communities {
        if members.is_empty() {
            continue;
        }

        let member_names: Vec<String> = members.iter().map(|&i| entities[i].clone()).collect();

        let internal_edges: f64 = members
            .iter()
            .map(|&i| {
                let entity = &entities[i];
                adjacency
                    .get(entity)
                    .map(|adj| {
                        adj.iter()
                            .filter(|nb| {
                                entity_idx
                                    .get(*nb)
                                    .map(|&idx| community_of[idx] == community_of[i])
                                    .unwrap_or(false)
                            })
                            .count()
                    })
                    .unwrap_or(0) as f64
            })
            .sum::<f64>()
            / 2.0;

        let expected = (members.len() as f64 / n as f64).powi(2) * total_edges * 2.0;
        let modularity = (internal_edges - expected) / total_edges;

        let summary_entity = members
            .iter()
            .max_by_key(|&&i| adjacency.get(&entities[i]).map(|a| a.len()).unwrap_or(0))
            .map(|&i| entities[i].clone())
            .unwrap_or_default();

        result.push(Community {
            id: comm_id,
            members: member_names,
            modularity,
            summary_entity,
        });
        comm_id += 1;
    }

    result.sort_by_key(|a| std::cmp::Reverse(a.members.len()));
    for (i, comm) in result.iter_mut().enumerate() {
        comm.id = i;
    }
    result
}
