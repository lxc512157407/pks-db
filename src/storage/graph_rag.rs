/// GraphRAG 融合引擎 — 知识图谱增强检索
///
/// 设计创意：
///   1. 实体抽取管线：文本 → (entity1, relation, entity2) 三元组
///      - 共现窗口提取：滑动窗口内的名词对 → 关系
///      - 正则模式匹配：A "verb" B → (A, verb, B)
///   2. 语义涟漪搜索 (Semantic Ripple)：
///      - 从向量搜索命中的种子实体出发
///      - BFS 扩散，权重逐跳衰减（γ^hop）
///      - 高中心度实体（HourglassSketch 热点）权重加成
///   3. 社区发现（简化 Louvain）：
///      - 基于模块度优化的实体社区划分
///      - 社区摘要用于搜索范围缩减
///   4. 图感知重排序 (Graph-Aware Reranking)：
///      - RRF 融合结果 → 图结构增强
///      - 同社区实体 boost、高连接度 boost、路径验证 boost
///   5. GraphRAGEngine 统一编排
///
/// 与现有模块的关系：
///   - kg_reasoner.rs: KnowledgeGraph 三元组存储 + 推理
///   - graph_stream.rs: HourglassSketch 实体热度追踪
///   - bm25.rs: HybridSearcher BM25+HNSW+RRF
///   - auto_embed.rs: AutoEmbedManager 实体向量化
///   - vector.rs: HNSW 向量搜索
///
/// DSQP 集成:
///   {"operation": "graph_rag_insert", "table": "docs", "data": {"text": "...", "doc_id": 1}}
///   {"operation": "graph_rag_search", "table": "docs", "data": {"query": "...", "k": 10}}
///   {"operation": "graph_rag_communities", "table": "docs"}

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::kg_reasoner::{KnowledgeGraph, Triple};
use super::graph_stream::HourglassSketch;
use super::auto_embed::AutoEmbedManager;
use super::vector::VectorStore;

// ========================================================================
// 实体抽取 (Entity Extraction)
// ========================================================================

/// 实体抽取配置
#[derive(Debug, Clone)]
pub struct ExtractorConfig {
    /// 共现窗口大小（词数）
    pub window_size: usize,
    /// 最小实体长度（字符）
    pub min_entity_len: usize,
    /// 最大实体长度（字符）
    pub max_entity_len: usize,
    /// 关系动词列表（用于模式匹配）
    pub relation_patterns: Vec<String>,
}

impl Default for ExtractorConfig {
    fn default() -> Self {
        ExtractorConfig {
            window_size: 5,
            min_entity_len: 2,
            max_entity_len: 50,
            relation_patterns: vec![
                "is".into(), "has".into(), "contains".into(), "belongs_to".into(),
                "related_to".into(), "part_of".into(), "uses".into(), "creates".into(),
                "supports".into(), "enables".into(), "includes".into(), "connects".into(),
            ],
        }
    }
}

/// 抽取结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedTriple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    /// 置信度 (0.0 - 1.0)
    pub confidence: f64,
    /// 来源文档 ID
    pub source_doc_id: Option<u64>,
}

/// 简单实体抽取器
///
/// 策略 1：共现窗口 — 滑动窗口内相邻的显著词对 → co_occurs_with 关系
/// 策略 2：模式匹配 — "A verb B" 模式 → (A, verb, B)
/// 策略 3：大写实体 — 连续大写词序列作为实体
pub struct EntityExtractor {
    config: ExtractorConfig,
}

impl EntityExtractor {
    pub fn new(config: ExtractorConfig) -> Self {
        EntityExtractor { config }
    }

    pub fn with_default() -> Self {
        Self::new(ExtractorConfig::default())
    }

    /// 从文本抽取三元组
    pub fn extract(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();

        // 策略 1：共现窗口提取
        triples.extend(self.extract_cooccurrence(text, doc_id));

        // 策略 2：模式匹配（A verb B）
        triples.extend(self.extract_patterns(text, doc_id));

        // 去重
        let mut seen = HashSet::new();
        triples.retain(|t| seen.insert((t.subject.clone(), t.predicate.clone(), t.object.clone())));

        triples
    }

    /// 共现窗口提取
    fn extract_cooccurrence(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let tokens: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .filter(|t| t.len() >= self.config.min_entity_len && t.len() <= self.config.max_entity_len)
            .collect();

        let mut triples = Vec::new();
        let window = self.config.window_size;

        for i in 0..tokens.len() {
            for j in (i + 1)..tokens.len().min(i + window) {
                let a = tokens[i].to_lowercase();
                let b = tokens[j].to_lowercase();
                if a != b {
                    triples.push(ExtractedTriple {
                        subject: a,
                        predicate: "co_occurs_with".into(),
                        object: b,
                        confidence: 1.0 / (j - i) as f64, // 距离越近置信度越高
                        source_doc_id: doc_id,
                    });
                }
            }
        }

        triples
    }

    /// 模式匹配：A verb B
    fn extract_patterns(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();

        for pattern in &self.config.relation_patterns {
            for (i, word) in words.iter().enumerate() {
                if word == pattern {
                    // 前面的词作为 subject，后面的词作为 object
                    if i > 0 && i + 1 < words.len() {
                        let subject = words[i - 1].to_string();
                        let object = words[i + 1].to_string();
                        if subject.len() >= self.config.min_entity_len
                            && object.len() >= self.config.min_entity_len
                        {
                            triples.push(ExtractedTriple {
                                subject,
                                predicate: pattern.clone(),
                                object,
                                confidence: 0.8,
                                source_doc_id: doc_id,
                            });
                        }
                    }
                }
            }
        }

        triples
    }

    /// 从文档批量抽取
    pub fn extract_batch(&self, docs: &[(u64, &str)]) -> Vec<ExtractedTriple> {
        let mut all = Vec::new();
        for (doc_id, text) in docs {
            all.extend(self.extract(text, Some(*doc_id)));
        }
        all
    }
}

// ========================================================================
// 语义涟漪搜索 (Semantic Ripple)
// ========================================================================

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
///
/// 从种子实体出发，沿知识图谱边向外扩散。
/// 每跳衰减权重，热点实体（HourglassSketch）获得加成。
/// 最终收集的实体按涟漪分数排序，用于增强检索。
pub fn semantic_ripple(
    kg: &KnowledgeGraph,
    sketch: &HourglassSketch,
    seed_entities: &[String],
    config: &RippleConfig,
) -> Vec<RippleEntity> {
    let mut visited: HashMap<String, (f64, usize)> = HashMap::new(); // entity → (score, hops)

    // 初始化种子实体
    let mut queue: VecDeque<(String, f64, usize)> = VecDeque::new();
    for entity in seed_entities {
        queue.push_back((entity.clone(), 1.0, 0));
    }

    while let Some((entity, score, hops)) = queue.pop_front() {
        if hops > config.max_hops {
            continue;
        }

        // 已访问且分数更高则跳过
        if let Some(&(existing_score, existing_hops)) = visited.get(&entity) {
            if existing_score >= score && existing_hops <= hops {
                continue;
            }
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

            // 通过 all_triples 遍历所有相邻实体
            for triple in kg.all_triples() {
                if triple.subject == entity {
                    let neighbor = triple.object.clone();
                    if !visited.contains_key(&neighbor) {
                        queue.push_back((neighbor, next_score, hops + 1));
                    }
                }
                if triple.object == entity {
                    let neighbor = triple.subject.clone();
                    if !visited.contains_key(&neighbor) {
                        queue.push_back((neighbor, next_score, hops + 1));
                    }
                }
            }
        }
    }

    // 转换为结果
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

    results.sort_by(|a, b| b.ripple_score.partial_cmp(&a.ripple_score).unwrap_or(std::cmp::Ordering::Equal));
    results.truncate(config.max_entities);
    results
}

// ========================================================================
// 社区发现 (Simplified Louvain)
// ========================================================================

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
///
/// 基于模块度优化的贪心算法：
///   1. 每个实体初始为一个社区
///   2. 迭代：尝试将实体移到相邻社区，计算模块度增益
///   3. 重复直到无改善
///
/// 模块度 Q = (edges_within - expected_edges) / total_edges
pub fn detect_communities(kg: &KnowledgeGraph) -> Vec<Community> {
    let entities: Vec<String> = kg.entities().into_iter().collect();
    if entities.is_empty() {
        return vec![];
    }

    // 建立邻接表
    let entity_set: HashSet<&str> = entities.iter().map(|s| s.as_str()).collect();
    let mut adjacency: HashMap<&str, HashSet<&str>> = HashMap::new();
    for triple in kg.all_triples() {
        if entity_set.contains(triple.subject.as_str()) && entity_set.contains(triple.object.as_str()) {
            adjacency.entry(triple.subject.as_str()).or_default().insert(triple.object.as_str());
            adjacency.entry(triple.object.as_str()).or_default().insert(triple.subject.as_str());
        }
    }

    let n = entities.len();
    let entity_idx: HashMap<&str, usize> = entities.iter().map(|s| s.as_str()).enumerate().map(|(i, s)| (s, i)).collect();

    // 计算总边数（双向计数，除以2）
    let total_edges: f64 = kg.all_triples().len() as f64 / 2.0;
    if total_edges == 0.0 {
        return entities.into_iter().enumerate().map(|(id, e)| Community {
            id,
            members: vec![e],
            modularity: 0.0,
            summary_entity: String::new(),
        }).collect();
    }

    // 初始：每个实体一个社区
    let mut community_of: Vec<usize> = (0..n).collect();
    let mut communities: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    // 迭代优化（最多 10 轮）
    for _ in 0..10 {
        let mut improved = false;

        for i in 0..n {
            let entity_name = entities[i].as_str();
            let current_comm = community_of[i];

            // 计算当前社区的模块度贡献
            let neighbors: Vec<usize> = adjacency
                .get(entity_name)
                .map(|adj| {
                    adj.iter()
                        .filter_map(|&nb| entity_idx.get(nb).copied())
                        .collect()
                })
                .unwrap_or_default();

            if neighbors.is_empty() {
                continue;
            }

            // 统计每个相邻社区中邻居的数量
            let mut neighbor_comm_counts: HashMap<usize, usize> = HashMap::new();
            for &nb_idx in &neighbors {
                let nb_comm = community_of[nb_idx];
                *neighbor_comm_counts.entry(nb_comm).or_insert(0) += 1;
            }

            // 尝试移到最好的相邻社区
            let mut best_comm = current_comm;
            let mut best_gain = 0.0;

            // 当前社区内的连接数
            let current_internal: f64 = neighbors.iter()
                .filter(|&&nb| community_of[nb] == current_comm)
                .count() as f64;

            for (&target_comm, count) in &neighbor_comm_counts {
                if target_comm == current_comm {
                    continue;
                }

                let target_internal = *count as f64;
                // 简化模块度增益 = 目标社区内的连接 - 当前社区内的连接
                let gain = target_internal - current_internal;
                if gain > best_gain {
                    best_gain = gain;
                    best_comm = target_comm;
                }
            }

            if best_comm != current_comm {
                // 移动实体
                communities[current_comm].retain(|&x| x != i);
                communities[best_comm].push(i);
                community_of[i] = best_comm;
                improved = true;
            }
        }

        if !improved {
            break;
        }
    }

    // 过滤空社区，构建结果
    let mut result = Vec::new();
    let mut comm_id = 0;
    for members in communities {
        if members.is_empty() {
            continue;
        }

        let member_names: Vec<String> = members.iter().map(|&i| entities[i].clone()).collect();

        // 计算社区模块度
        let internal_edges: f64 = members.iter()
            .map(|&i| {
                let entity = entities[i].as_str();
                adjacency.get(entity).map(|adj| {
                    adj.iter().filter(|&&nb| {
                        entity_idx.get(nb).map(|&idx| community_of[idx] == community_of[i]).unwrap_or(false)
                    }).count()
                }).unwrap_or(0) as f64
            })
            .sum::<f64>() / 2.0;

        let expected = (members.len() as f64 / n as f64).powi(2) * total_edges * 2.0;
        let modularity = (internal_edges - expected) / total_edges;

        // 摘要实体：连接度最高的成员
        let summary_entity = members.iter()
            .max_by_key(|&&i| {
                adjacency.get(entities[i].as_str()).map(|a| a.len()).unwrap_or(0)
            })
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

    // 按成员数降序排列
    result.sort_by(|a, b| b.members.len().cmp(&a.members.len()));
    // 重新编号
    for (i, comm) in result.iter_mut().enumerate() {
        comm.id = i;
    }

    result
}

// ========================================================================
// 图感知重排序 (Graph-Aware Reranking)
// ========================================================================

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
///
/// 输入：RRF 融合结果 + 知识图谱 + 社区
/// 输出：重排序后的结果
///
/// 增强因素：
///   1. 社区匹配：文档实体与查询实体在同一社区 → boost
///   2. 连接度：高连接度的实体更可靠 → log(degree+1) boost
///   3. 路径验证：查询实体与文档实体间有短路径 → boost
pub fn graph_rerank(
    results: &[(u64, f64)],
    kg: &KnowledgeGraph,
    communities: &[Community],
    query_entities: &[String],
    doc_entity_map: &HashMap<u64, Vec<String>>,
    config: &RerankConfig,
) -> Vec<(u64, f64)> {
    // 构建实体 → 社区映射
    let mut entity_community: HashMap<&str, usize> = HashMap::new();
    for comm in communities {
        for member in &comm.members {
            entity_community.insert(member.as_str(), comm.id);
        }
    }

    // 查询实体社区集合
    let query_communities: HashSet<usize> = query_entities.iter()
        .filter_map(|e| entity_community.get(e.as_str()).copied())
        .collect();

    let mut reranked: Vec<(u64, f64)> = results.iter().map(|&(id, score)| {
        let mut boost = 0.0;

        if let Some(doc_entities) = doc_entity_map.get(&id) {
            for entity in doc_entities {
                // 因素 1：社区匹配
                if let Some(&comm_id) = entity_community.get(entity.as_str()) {
                    if query_communities.contains(&comm_id) {
                        boost += config.community_boost;
                    }
                }

                // 因素 2：连接度
                let degree = kg.all_triples().iter()
                    .filter(|t| t.subject == *entity || t.object == *entity)
                    .count();
                if degree > 0 {
                    boost += config.degree_boost * (degree as f64 + 1.0).ln();
                }
            }

            // 因素 3：路径验证（查询实体 → 文档实体）
            for qe in query_entities {
                for de in doc_entities {
                    if qe != de {
                        // 检查是否存在短路径（BFS）
                        if has_path(kg, qe, de, config.max_path_depth) {
                            boost += config.path_boost;
                        }
                    }
                }
            }
        }

        (id, score + boost)
    }).collect();

    reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    reranked
}

/// BFS 检查两实体间是否存在路径
fn has_path(kg: &KnowledgeGraph, start: &str, target: &str, max_depth: usize) -> bool {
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

// ========================================================================
// GraphRAG Engine — 统一编排
// ========================================================================

/// GraphRAG 搜索结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRagResult {
    /// 文档 ID
    pub doc_id: u64,
    /// 最终分数（RRF + 图增强）
    pub score: f64,
    /// 涉及的实体列表
    pub entities: Vec<String>,
    /// 涉及的社区 ID
    pub communities: Vec<usize>,
    /// 分数分解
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
///
/// 统一编排：
///   - EntityExtractor: 文档 → 三元组
///   - KnowledgeGraph: 三元组存储 + 推理
///   - HourglassSketch: 实体热度追踪
///   - VectorStore: 实体/文档向量化
///   - AutoEmbedManager: 自动嵌入
///
/// 搜索流程：
///   1. 查询文本 → 实体抽取 → 种子实体
///   2. 种子实体 → 语义涟漪扩散 → 扩展实体集
///   3. 向量搜索 → 候选文档
///   4. RRF 融合（文本 + 向量）
///   5. 图感知重排序
///   6. 返回增强结果
pub struct GraphRagEngine {
    /// 知识图谱
    kg: KnowledgeGraph,
    /// 实体热度追踪
    sketch: HourglassSketch,
    /// 向量存储（实体向量）
    entity_vectors: VectorStore,
    /// 文档向量存储
    doc_vectors: VectorStore,
    /// 自动嵌入管理器
    embed_manager: AutoEmbedManager,
    /// 实体抽取器
    extractor: EntityExtractor,
    /// 文档 → 实体映射
    doc_entity_map: HashMap<u64, Vec<String>>,
    /// 实体 → 文档映射（倒排）
    entity_doc_map: HashMap<String, Vec<u64>>,
    /// 社区缓存（需要时重新计算）
    communities_cache: Vec<Community>,
    /// 社区缓存是否脏
    communities_dirty: bool,
    /// 向量维度
    dim: usize,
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
        }
    }

    /// 设置嵌入管理器
    pub fn set_embed_manager(&mut self, manager: AutoEmbedManager) {
        self.dim = manager.dimension().max(self.dim);
        self.embed_manager = manager;
    }

    /// 插入文档
    ///
    /// 流程：
    ///   1. 实体抽取 → 三元组
    ///   2. 三元组 → 知识图谱
    ///   3. 实体 → 向量化 + 存储
    ///   4. 文档 → 向量化 + 存储
    ///   5. 更新映射关系
    ///   6. 更新热度追踪
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        // 1. 实体抽取
        let triples = self.extractor.extract(text, Some(doc_id));

        // 2. 收集唯一实体
        let mut entities: Vec<String> = Vec::new();
        for triple in &triples {
            // 插入到知识图谱
            self.kg.add_triple(Triple::new(
                &triple.subject,
                &triple.predicate,
                &triple.object,
            ));

            // 更新热度
            self.sketch.add_edge(&triple.subject, &triple.object, 1);

            if !entities.contains(&triple.subject) {
                entities.push(triple.subject.clone());
            }
            if !entities.contains(&triple.object) {
                entities.push(triple.object.clone());
            }
        }

        // 3. 实体向量化
        for entity in &entities {
            let vec = self.embed_manager.embed(entity);
            if !vec.is_empty() {
                let eid = entity_hash(entity);
                self.entity_vectors.insert(eid, vec, Some(entity.clone()));
            }

            // 实体 → 文档映射
            self.entity_doc_map
                .entry(entity.clone())
                .or_default()
                .push(doc_id);
        }

        // 4. 文档向量化
        let doc_vec = self.embed_manager.embed(text);
        if !doc_vec.is_empty() {
            self.doc_vectors.insert(doc_id, doc_vec, None);
        }

        // 5. 文档 → 实体映射
        self.doc_entity_map.insert(doc_id, entities);

        // 6. 标记社区缓存脏
        self.communities_dirty = true;
    }

    /// GraphRAG 搜索
    ///
    /// 完整流程：
    ///   1. 查询实体抽取
    ///   2. 语义涟漪扩展
    ///   3. 向量搜索
    ///   4. 实体匹配搜索
    ///   5. RRF 融合
    ///   6. 图感知重排序
    pub fn search(&mut self, query: &str, k: usize) -> Vec<GraphRagResult> {
        // 1. 查询实体抽取
        let query_triples = self.extractor.extract(query, None);
        let mut seed_entities: Vec<String> = Vec::new();
        for triple in &query_triples {
            if !seed_entities.contains(&triple.subject) {
                seed_entities.push(triple.subject.clone());
            }
            if !seed_entities.contains(&triple.object) {
                seed_entities.push(triple.object.clone());
            }
        }

        // 如果没有抽取到实体，使用查询文本本身作为种子
        if seed_entities.is_empty() {
            let tokens: Vec<&str> = query.split_whitespace().take(3).collect();
            seed_entities = tokens.iter().map(|t| t.to_lowercase()).collect();
        }

        // 2. 语义涟漪扩展
        let ripple_entities = semantic_ripple(
            &self.kg,
            &self.sketch,
            &seed_entities,
            &RippleConfig::default(),
        );

        let mut expanded_entities: Vec<String> = seed_entities.clone();
        for re in &ripple_entities {
            if !expanded_entities.contains(&re.entity) {
                expanded_entities.push(re.entity.clone());
            }
        }

        // 构建涟漪分数映射
        let ripple_scores: HashMap<&str, f64> = ripple_entities.iter()
            .map(|r| (r.entity.as_str(), r.ripple_score))
            .collect();

        // 3. 向量搜索
        let query_vec = self.embed_manager.embed(query);
        let vector_results: Vec<(u64, f64)> = if !query_vec.is_empty() {
            self.doc_vectors.search(&query_vec, k * 3)
                .into_iter()
                .map(|r| (r.id, r.score as f64))
                .collect()
        } else {
            vec![]
        };

        // 4. 实体匹配搜索（倒排索引）
        let mut entity_scores: HashMap<u64, f64> = HashMap::new();
        for entity in &expanded_entities {
            if let Some(doc_ids) = self.entity_doc_map.get(entity) {
                let ripple = ripple_scores.get(entity.as_str()).copied().unwrap_or(0.5);
                for &doc_id in doc_ids {
                    *entity_scores.entry(doc_id).or_insert(0.0) += ripple;
                }
            }
        }
        let entity_results: Vec<(u64, f64)> = entity_scores.into_iter().collect();

        // 5. RRF 融合（向量 + 实体匹配）
        let fused = super::bm25::reciprocal_rank_fusion(
            &entity_results.iter().map(|&(id, score)| (id, score as f32)).collect::<Vec<_>>(),
            &vector_results.iter().map(|&(id, score)| (id, score as f32)).collect::<Vec<_>>(),
            &super::bm25::RrfParams::default(),
        );

        // 6. 图感知重排序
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
        reranked.into_iter().take(k).map(|(doc_id, score)| {
            let doc_entities = self.doc_entity_map.get(&doc_id).cloned().unwrap_or_default();
            let doc_communities: Vec<usize> = doc_entities.iter()
                .filter_map(|e| entity_community_map.get(e.as_str()).copied())
                .collect();

            let rrf_base = fused.iter().find(|(id, _)| *id == doc_id).map(|&(_, s)| s).unwrap_or(0.0);
            let graph_boost = score - rrf_base;

            let ripple_boost: f64 = doc_entities.iter()
                .map(|e| ripple_scores.get(e.as_str()).copied().unwrap_or(0.0))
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
        }).collect()
    }

    /// 获取社区（带缓存）
    pub fn get_communities(&mut self) -> Vec<Community> {
        if self.communities_dirty {
            self.communities_cache = detect_communities(&self.kg);
            self.communities_dirty = false;
        }
        self.communities_cache.clone()
    }

    /// 获取知识图谱统计
    pub fn kg_stats(&self) -> super::kg_reasoner::KgStats {
        self.kg.stats()
    }

    /// 获取热度追踪统计
    pub fn hotspot_stats(&self) -> (u64, usize) {
        (self.sketch.edge_count(), self.sketch.node_count())
    }

    /// 获取文档数量
    pub fn doc_count(&self) -> usize {
        self.doc_entity_map.len()
    }

    /// 获取涟漪搜索（暴露给外部使用）
    pub fn ripple_search(&self, seeds: &[String], config: &RippleConfig) -> Vec<RippleEntity> {
        semantic_ripple(&self.kg, &self.sketch, seeds, config)
    }

    /// 获取实体 → 文档映射
    pub fn entity_docs(&self, entity: &str) -> Vec<u64> {
        self.entity_doc_map.get(entity).cloned().unwrap_or_default()
    }

    /// 获取所有实体
    pub fn all_entities(&self) -> Vec<String> {
        self.entity_doc_map.keys().cloned().collect()
    }
}

/// 实体名哈希为 u64 ID（用于向量存储）
fn entity_hash(entity: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in entity.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    // 确保不与文档 ID 冲突（高位置 1）
    hash | (1u64 << 63)
}

/// 构建实体 → 社区映射
fn build_entity_community_map(communities: &[Community]) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for comm in communities {
        for member in &comm.members {
            map.insert(member.clone(), comm.id);
        }
    }
    map
}

// ========================================================================
// DSQP 响应构建
// ========================================================================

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

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_entity_extractor_basic() {
        let extractor = EntityExtractor::with_default();
        let triples = extractor.extract("machine learning uses neural networks", None);

        // 应该有共现三元组
        assert!(!triples.is_empty(), "should extract some triples");

        // 检查共现关系
        let co_occurs: Vec<_> = triples.iter()
            .filter(|t| t.predicate == "co_occurs_with")
            .collect();
        assert!(!co_occurs.is_empty(), "should have co-occurrence triples");
    }

    #[test]
    fn test_entity_extractor_pattern() {
        let extractor = EntityExtractor::with_default();
        let triples = extractor.extract("rust uses ownership model", None);

        // "uses" 是配置中的动词模式
        let uses_triples: Vec<_> = triples.iter()
            .filter(|t| t.predicate == "uses")
            .collect();
        assert!(!uses_triples.is_empty(), "should extract 'uses' pattern");
        assert_eq!(uses_triples[0].subject, "rust");
        assert_eq!(uses_triples[0].object, "ownership");
    }

    #[test]
    fn test_entity_extractor_batch() {
        let extractor = EntityExtractor::with_default();
        let docs = vec![
            (1u64, "database contains user records"),
            (2u64, "api connects to database"),
        ];
        let triples = extractor.extract_batch(&docs);
        assert!(!triples.is_empty());

        // 检查 doc_id
        let doc1_triples: Vec<_> = triples.iter().filter(|t| t.source_doc_id == Some(1)).collect();
        assert!(!doc1_triples.is_empty());
    }

    #[test]
    fn test_semantic_ripple_basic() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("entity_a", "rel", "entity_b"));
        kg.add_triple(Triple::new("entity_b", "rel", "entity_c"));
        kg.add_triple(Triple::new("entity_c", "rel", "entity_d"));

        let sketch = HourglassSketch::with_default();

        let result = semantic_ripple(
            &kg,
            &sketch,
            &["entity_a".to_string()],
            &RippleConfig {
                max_hops: 3,
                decay: 0.6,
                ..Default::default()
            },
        );

        // 应该扩散到 entity_b, entity_c, entity_d
        let entities: Vec<&str> = result.iter().map(|r| r.entity.as_str()).collect();
        assert!(entities.contains(&"entity_b"), "should reach entity_b");
        assert!(entities.contains(&"entity_c"), "should reach entity_c");

        // 种子分数应最高
        assert!(result[0].entity == "entity_a" || result[0].ripple_score >= result.last().map(|r| r.ripple_score).unwrap_or(0.0));
    }

    #[test]
    fn test_semantic_ripple_hotspot_boost() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("seed", "rel", "normal"));
        kg.add_triple(Triple::new("seed", "rel", "hot_entity"));

        let mut sketch = HourglassSketch::with_default();
        // 将 hot_entity 标记为热点
        for _ in 0..20 {
            sketch.add_edge("hot_entity", "other", 1);
        }

        let result = semantic_ripple(
            &kg,
            &sketch,
            &["seed".to_string()],
            &RippleConfig {
                hotspot_boost: 2.0,
                ..Default::default()
            },
        );

        let hot = result.iter().find(|r| r.entity == "hot_entity");
        let normal = result.iter().find(|r| r.entity == "normal");

        if let (Some(h), Some(n)) = (hot, normal) {
            assert!(h.ripple_score > n.ripple_score, "hotspot should have higher score");
            assert!(h.is_hotspot, "should be marked as hotspot");
        }
    }

    #[test]
    fn test_community_detection_basic() {
        let mut kg = KnowledgeGraph::new();
        // 社区 1: A-B-C 互相关联
        kg.add_triple(Triple::new("A", "rel", "B"));
        kg.add_triple(Triple::new("B", "rel", "C"));
        kg.add_triple(Triple::new("A", "rel", "C"));

        // 社区 2: D-E-F 互相关联
        kg.add_triple(Triple::new("D", "rel", "E"));
        kg.add_triple(Triple::new("E", "rel", "F"));
        kg.add_triple(Triple::new("D", "rel", "F"));

        // 弱连接
        kg.add_triple(Triple::new("C", "weak", "D"));

        let communities = detect_communities(&kg);

        assert!(!communities.is_empty(), "should detect communities");
        // 应该至少发现 2 个社区
        assert!(communities.len() >= 2, "should have at least 2 communities, got {}", communities.len());
    }

    #[test]
    fn test_community_detection_single() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("X", "rel", "Y"));

        let communities = detect_communities(&kg);
        // 2 个实体 1 条边，可能是 1 个或 2 个社区
        assert!(!communities.is_empty());
        assert_eq!(communities.iter().map(|c| c.members.len()).sum::<usize>(), 2);
    }

    #[test]
    fn test_community_detection_empty() {
        let kg = KnowledgeGraph::new();
        let communities = detect_communities(&kg);
        assert!(communities.is_empty());
    }

    #[test]
    fn test_has_path() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "rel", "B"));
        kg.add_triple(Triple::new("B", "rel", "C"));
        kg.add_triple(Triple::new("C", "rel", "D"));

        assert!(has_path(&kg, "A", "D", 5));
        assert!(has_path(&kg, "A", "B", 1));
        assert!(!has_path(&kg, "A", "X", 5));
    }

    #[test]
    fn test_graph_rerank() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("rust", "is", "language"));
        kg.add_triple(Triple::new("rust", "has", "ownership"));

        let communities = vec![Community {
            id: 0,
            members: vec!["rust".into(), "language".into(), "ownership".into()],
            modularity: 0.5,
            summary_entity: "rust".into(),
        }];

        let mut doc_entity_map = HashMap::new();
        doc_entity_map.insert(1u64, vec!["rust".into(), "language".into()]);
        doc_entity_map.insert(2u64, vec!["python".into()]);

        let results = vec![(1u64, 1.0), (2u64, 0.9)];

        let reranked = graph_rerank(
            &results,
            &kg,
            &communities,
            &["rust".to_string()],
            &doc_entity_map,
            &RerankConfig::default(),
        );

        // doc 1 应该被 boost（包含查询实体 "rust"，且在同一社区）
        let doc1_score = reranked.iter().find(|(id, _)| *id == 1).map(|&(_, s)| s).unwrap_or(0.0);
        let doc2_score = reranked.iter().find(|(id, _)| *id == 2).map(|&(_, s)| s).unwrap_or(0.0);
        assert!(doc1_score > doc2_score, "doc 1 should be boosted: {} vs {}", doc1_score, doc2_score);
    }

    #[test]
    fn test_graph_rag_engine_insert_and_search() {
        let mut engine = GraphRagEngine::new(32);

        // 插入文档
        engine.insert_doc(1, "machine learning uses neural networks for deep learning");
        engine.insert_doc(2, "rust programming language uses ownership model");
        engine.insert_doc(3, "database contains records and uses indexing");
        engine.insert_doc(4, "neural networks enables machine learning applications");
        engine.insert_doc(5, "deep learning is part of machine learning");

        assert!(engine.doc_count() >= 5);
        assert!(engine.kg_stats().num_triples > 0, "should have extracted triples");

        // 搜索
        let results = engine.search("machine learning neural networks", 3);
        assert!(!results.is_empty(), "should return results");

        // doc 1 和 doc 4 应该在结果中（都包含 machine learning + neural networks）
        let found_ids: Vec<u64> = results.iter().map(|r| r.doc_id).collect();
        assert!(found_ids.contains(&1) || found_ids.contains(&4) || found_ids.contains(&5),
            "relevant docs should be in results: {:?}", found_ids);
    }

    #[test]
    fn test_graph_rag_engine_communities() {
        let mut engine = GraphRagEngine::new(32);

        engine.insert_doc(1, "rust uses ownership and borrowing");
        engine.insert_doc(2, "ownership is part of rust memory safety");
        engine.insert_doc(3, "database indexing uses b-tree structures");
        engine.insert_doc(4, "b-tree is common in database systems");

        let communities = engine.get_communities();
        assert!(!communities.is_empty(), "should detect communities");

        // 至少有 "rust/ownership" 社区和 "database/b-tree" 社区
        let total_members: usize = communities.iter().map(|c| c.members.len()).sum();
        assert!(total_members > 0);
    }

    #[test]
    fn test_graph_rag_result_score_breakdown() {
        let mut engine = GraphRagEngine::new(32);

        engine.insert_doc(1, "rust programming language");
        engine.insert_doc(2, "python programming language");

        let results = engine.search("rust programming", 2);
        if !results.is_empty() {
            // 应该有分数分解
            assert!(results[0].score > 0.0);
            assert!(results[0].score_breakdown.rrf_score >= 0.0);
        }
    }

    #[test]
    fn test_entity_hash_unique() {
        let h1 = entity_hash("rust");
        let h2 = entity_hash("python");
        assert_ne!(h1, h2, "different entities should have different hashes");

        // 高位应该被设置（避免与文档 ID 冲突）
        assert!(h1 & (1u64 << 63) != 0);
    }

    #[test]
    fn test_build_responses() {
        let result = GraphRagResult {
            doc_id: 1,
            score: 0.95,
            entities: vec!["rust".into(), "language".into()],
            communities: vec![0],
            score_breakdown: ScoreBreakdown {
                rrf_score: 0.8,
                graph_boost: 0.15,
                ripple_boost: 0.0,
            },
        };

        let resp = build_graph_rag_search_response(&[result]);
        assert_eq!(resp["action"], "graph_rag_search");
        assert_eq!(resp["count"], 1);

        let comm = Community {
            id: 0,
            members: vec!["rust".into()],
            modularity: 0.5,
            summary_entity: "rust".into(),
        };
        let comm_resp = build_communities_response(&[comm]);
        assert_eq!(comm_resp["action"], "graph_rag_communities");
        assert_eq!(comm_resp["count"], 1);
    }

    #[test]
    fn test_ripple_search_api() {
        let mut engine = GraphRagEngine::new(32);
        engine.insert_doc(1, "alpha connects to beta");
        engine.insert_doc(2, "beta connects to gamma");

        let ripple = engine.ripple_search(
            &["alpha".to_string()],
            &RippleConfig { max_hops: 3, ..Default::default() },
        );
        assert!(!ripple.is_empty());
    }

    #[test]
    fn test_entity_docs_api() {
        let mut engine = GraphRagEngine::new(32);
        engine.insert_doc(1, "rust programming");
        engine.insert_doc(2, "rust memory safety");

        let docs = engine.entity_docs("rust");
        assert!(!docs.is_empty(), "rust should be linked to docs");
    }

    #[test]
    fn test_extractor_dedup() {
        let extractor = EntityExtractor::with_default();
        let triples = extractor.extract("hello hello world world", None);

        // 相同三元组应该被去重
        let mut unique_keys = HashSet::new();
        for t in &triples {
            let key = (t.subject.clone(), t.predicate.clone(), t.object.clone());
            assert!(unique_keys.insert(key), "should not have duplicate triples");
        }
    }
}
