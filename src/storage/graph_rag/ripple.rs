//! 语义涟漪搜索 (Semantic Ripple)
//!
//! 从种子实体出发，沿知识图谱边向外扩散。
//! 每跳衰减权重，热点实体（HourglassSketch）获得加成。
//!
//! 实现成熟度: [Partial]

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use super::super::graph_stream::HourglassSketch;
use super::super::kg_reasoner::KnowledgeGraph;

/// 涟漪搜索配置
#[derive(Debug, Clone)]
pub struct RippleConfig {
    /// 衰减因子 γ（每跳权重乘以 γ）
    pub decay: f64,
    /// 最大扩散跳数
    pub max_hops: usize,
    /// 最大收集实体数
    pub max_entities: usize,
    /// 热点加成系数（来自 HourglassSketch）
    pub hotspot_boost: f64,
    /// 最小涟漪分数（低于此值的实体被丢弃）
    pub min_score: f64,
}

impl Default for RippleConfig {
    fn default() -> Self {
        RippleConfig {
            decay: 0.6,
            max_hops: 3,
            max_entities: 100,
            hotspot_boost: 1.5,
            min_score: 0.05,
        }
    }
}

/// 涟漪搜索结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RippleEntity {
    /// 实体名
    pub entity: String,
    /// 涟漪分数（0.0 - 1.0）
    pub ripple_score: f64,
    /// 跳数（0 = 种子实体）
    pub hops: usize,
    /// 是否为热点实体
    pub is_hotspot: bool,
}

/// 语义涟漪搜索
pub fn semantic_ripple(
    kg: &KnowledgeGraph,
    sketch: &HourglassSketch,
    seed_entities: &[String],
    config: &RippleConfig,
) -> Vec<RippleEntity> {
    let visited: HashMap<String, (f64, usize)> = HashMap::new();
    let mut queue: VecDeque<(String, f64, usize)> = VecDeque::new();

    // 初始化种子实体
    for entity in seed_entities {
        queue.push_back((entity.clone(), 1.0, 0));
    }

    ripple_bfs(kg, sketch, config, visited, &mut queue)
}

/// BFS 扩散核心逻辑
fn ripple_bfs(
    kg: &KnowledgeGraph,
    sketch: &HourglassSketch,
    config: &RippleConfig,
    mut visited: HashMap<String, (f64, usize)>,
    queue: &mut VecDeque<(String, f64, usize)>,
) -> Vec<RippleEntity> {
    while let Some((entity, score, hops)) = queue.pop_front() {
        if hops > config.max_hops {
            continue;
        }

        // 已访问且分数更高则跳过
        if let Some(&(existing_score, existing_hops)) = visited.get(&entity)
            && existing_score >= score
            && existing_hops <= hops
        {
            continue;
        }

        // 热点加成
        let deg = sketch.query_degree(&entity);
        let is_hotspot = deg.total_weight > 0;
        let final_score = if is_hotspot {
            score * config.hotspot_boost
        } else {
            score
        };

        visited.insert(entity.clone(), (final_score, hops));

        if visited.len() >= config.max_entities {
            break;
        }

        // 扩散：查找所有相邻实体
        if hops < config.max_hops {
            let next_score = final_score * config.decay;
            if next_score < config.min_score {
                continue;
            }
            expand_neighbors(kg, &entity, next_score, hops, &visited, queue);
        }
    }

    // 转换为结果并排序
    let mut results: Vec<RippleEntity> = visited
        .into_iter()
        .map(|(entity, (score, hops))| {
            let deg = sketch.query_degree(&entity);
            RippleEntity {
                entity,
                ripple_score: score,
                hops,
                is_hotspot: deg.total_weight > 0,
            }
        })
        .filter(|r| r.ripple_score >= config.min_score)
        .collect();

    results.sort_by(|a, b| {
        b.ripple_score
            .partial_cmp(&a.ripple_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results.truncate(config.max_entities);
    results
}

/// 扩展邻居实体
fn expand_neighbors(
    kg: &KnowledgeGraph,
    entity: &str,
    next_score: f64,
    hops: usize,
    visited: &HashMap<String, (f64, usize)>,
    queue: &mut VecDeque<(String, f64, usize)>,
) {
    // 走 subject+object 索引，避免对全图谱做 O(N) 扫描
    for triple in kg.find_neighbors(entity) {
        let neighbor = if triple.subject == entity {
            triple.object.clone()
        } else if triple.object == entity {
            triple.subject.clone()
        } else {
            continue;
        };

        // 与 ripple_bfs 一致：已访问且分数更高、跳数更少则跳过
        if let Some(&(existing_score, existing_hops)) = visited.get(&neighbor)
            && existing_score >= next_score
            && existing_hops <= hops + 1
        {
            continue;
        }
        queue.push_back((neighbor, next_score, hops + 1));
    }
}
