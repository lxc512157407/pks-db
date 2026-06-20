/// GraphRAG 铻嶅悎寮曟搸 鈥?鐭ヨ瘑鍥捐氨澧炲己妫€绱?///
/// 璁捐鍒涙剰锛?///   1. 瀹炰綋鎶藉彇绠＄嚎锛氭枃鏈?鈫?(entity1, relation, entity2) 涓夊厓缁?///      - 鍏辩幇绐楀彛鎻愬彇锛氭粦鍔ㄧ獥鍙ｅ唴鐨勫悕璇嶅 鈫?鍏崇郴
///      - 姝ｅ垯妯″紡鍖归厤锛欰 "verb" B 鈫?(A, verb, B)
///   2. 璇箟娑熸吉鎼滅储 (Semantic Ripple)锛?///      - 浠庡悜閲忔悳绱㈠懡涓殑绉嶅瓙瀹炰綋鍑哄彂
///      - BFS 鎵╂暎锛屾潈閲嶉€愯烦琛板噺锛埼砠hop锛?///      - 楂樹腑蹇冨害瀹炰綋锛圚ourglassSketch 鐑偣锛夋潈閲嶅姞鎴?///   3. 绀惧尯鍙戠幇锛堢畝鍖?Louvain锛夛細
///      - 鍩轰簬妯″潡搴︿紭鍖栫殑瀹炰綋绀惧尯鍒掑垎
///      - 绀惧尯鎽樿鐢ㄤ簬鎼滅储鑼冨洿缂╁噺
///   4. 鍥炬劅鐭ラ噸鎺掑簭 (Graph-Aware Reranking)锛?///      - RRF 铻嶅悎缁撴灉 鈫?鍥剧粨鏋勫寮?///      - 鍚岀ぞ鍖哄疄浣?boost銆侀珮杩炴帴搴?boost銆佽矾寰勯獙璇?boost
///   5. GraphRAGEngine 缁熶竴缂栨帓
///
/// 涓庣幇鏈夋ā鍧楃殑鍏崇郴锛?///   - kg_reasoner.rs: KnowledgeGraph 涓夊厓缁勫瓨鍌?+ 鎺ㄧ悊
///   - graph_stream.rs: HourglassSketch 瀹炰綋鐑害杩借釜
///   - bm25.rs: HybridSearcher BM25+HNSW+RRF
///   - auto_embed.rs: AutoEmbedManager 瀹炰綋鍚戦噺鍖?///   - vector.rs: HNSW 鍚戦噺鎼滅储
///
/// DSQP 闆嗘垚:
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
// 瀹炰綋鎶藉彇 (Entity Extraction)
// ========================================================================

/// 瀹炰綋鎶藉彇閰嶇疆
#[derive(Debug, Clone)]
pub struct ExtractorConfig {
    /// 鍏辩幇绐楀彛澶у皬锛堣瘝鏁帮級
    pub window_size: usize,
    /// 鏈€灏忓疄浣撻暱搴︼紙瀛楃锛?    pub min_entity_len: usize,
    /// 鏈€澶у疄浣撻暱搴︼紙瀛楃锛?    pub max_entity_len: usize,
    /// 鍏崇郴鍔ㄨ瘝鍒楄〃锛堢敤浜庢ā寮忓尮閰嶏級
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

/// 鎶藉彇缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedTriple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    /// 缃俊搴?(0.0 - 1.0)
    pub confidence: f64,
    /// 鏉ユ簮鏂囨。 ID
    pub source_doc_id: Option<u64>,
}

/// 绠€鍗曞疄浣撴娊鍙栧櫒
///
/// 绛栫暐 1锛氬叡鐜扮獥鍙?鈥?婊戝姩绐楀彛鍐呯浉閭荤殑鏄捐憲璇嶅 鈫?co_occurs_with 鍏崇郴
/// 绛栫暐 2锛氭ā寮忓尮閰?鈥?"A verb B" 妯″紡 鈫?(A, verb, B)
/// 绛栫暐 3锛氬ぇ鍐欏疄浣?鈥?杩炵画澶у啓璇嶅簭鍒椾綔涓哄疄浣?pub struct EntityExtractor {
    config: ExtractorConfig,
}

impl EntityExtractor {
    pub fn new(config: ExtractorConfig) -> Self {
        EntityExtractor { config }
    }

    pub fn with_default() -> Self {
        Self::new(ExtractorConfig::default())
    }

    /// 浠庢枃鏈娊鍙栦笁鍏冪粍
    pub fn extract(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();

        // 绛栫暐 1锛氬叡鐜扮獥鍙ｆ彁鍙?        triples.extend(self.extract_cooccurrence(text, doc_id));

        // 绛栫暐 2锛氭ā寮忓尮閰嶏紙A verb B锛?        triples.extend(self.extract_patterns(text, doc_id));

        // 鍘婚噸
        let mut seen = HashSet::new();
        triples.retain(|t| seen.insert((t.subject.clone(), t.predicate.clone(), t.object.clone())));

        triples
    }

    /// 鍏辩幇绐楀彛鎻愬彇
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
                        confidence: 1.0 / (j - i) as f64, // 璺濈瓒婅繎缃俊搴﹁秺楂?                        source_doc_id: doc_id,
                    });
                }
            }
        }

        triples
    }

    /// 妯″紡鍖归厤锛欰 verb B
    fn extract_patterns(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();

        for pattern in &self.config.relation_patterns {
            for (i, word) in words.iter().enumerate() {
                if word == pattern {
                    // 鍓嶉潰鐨勮瘝浣滀负 subject锛屽悗闈㈢殑璇嶄綔涓?object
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

    /// 浠庢枃妗ｆ壒閲忔娊鍙?    pub fn extract_batch(&self, docs: &[(u64, &str)]) -> Vec<ExtractedTriple> {
        let mut all = Vec::new();
        for (doc_id, text) in docs {
            all.extend(self.extract(text, Some(*doc_id)));
        }
        all
    }
}

// ========================================================================
// 璇箟娑熸吉鎼滅储 (Semantic Ripple)
// ========================================================================

/// 娑熸吉鎼滅储閰嶇疆
#[derive(Debug, Clone)]
pub struct RippleConfig {
    /// 琛板噺鍥犲瓙 纬锛堟瘡璺虫潈閲嶄箻浠?纬锛?    pub decay: f64,
    /// 鏈€澶ф墿鏁ｈ烦鏁?    pub max_hops: usize,
    /// 鏈€澶ф敹闆嗗疄浣撴暟
    pub max_entities: usize,
    /// 鐑偣鍔犳垚绯绘暟锛堟潵鑷?HourglassSketch锛?    pub hotspot_boost: f64,
    /// 鏈€灏忔稛婕垎鏁帮紙浣庝簬姝ゅ€肩殑瀹炰綋琚涪寮冿級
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

/// 娑熸吉鎼滅储缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RippleEntity {
    /// 瀹炰綋鍚?    pub entity: String,
    /// 娑熸吉鍒嗘暟锛?.0 - 1.0锛?    pub ripple_score: f64,
    /// 璺虫暟锛? = 绉嶅瓙瀹炰綋锛?    pub hops: usize,
    /// 鏄惁涓虹儹鐐瑰疄浣?    pub is_hotspot: bool,
}

/// 璇箟娑熸吉鎼滅储
///
/// 浠庣瀛愬疄浣撳嚭鍙戯紝娌跨煡璇嗗浘璋辫竟鍚戝鎵╂暎銆?/// 姣忚烦琛板噺鏉冮噸锛岀儹鐐瑰疄浣擄紙HourglassSketch锛夎幏寰楀姞鎴愩€?/// 鏈€缁堟敹闆嗙殑瀹炰綋鎸夋稛婕垎鏁版帓搴忥紝鐢ㄤ簬澧炲己妫€绱€?pub fn semantic_ripple(
    kg: &KnowledgeGraph,
    sketch: &HourglassSketch,
    seed_entities: &[String],
    config: &RippleConfig,
) -> Vec<RippleEntity> {
    let mut visited: HashMap<String, (f64, usize)> = HashMap::new(); // entity 鈫?(score, hops)

    // 鍒濆鍖栫瀛愬疄浣?    let mut queue: VecDeque<(String, f64, usize)> = VecDeque::new();
    for entity in seed_entities {
        queue.push_back((entity.clone(), 1.0, 0));
    }

    while let Some((entity, score, hops)) = queue.pop_front() {
        if hops > config.max_hops {
            continue;
        }

        // 宸茶闂笖鍒嗘暟鏇撮珮鍒欒烦杩?        if let Some(&(existing_score, existing_hops)) = visited.get(&entity) {
            if existing_score >= score && existing_hops <= hops {
                continue;
            }
        }

        // 鐑偣鍔犳垚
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

        // 鎵╂暎锛氭煡鎵炬墍鏈夌浉閭诲疄浣?        if hops < config.max_hops {
            let next_score = final_score * config.decay;

            if next_score < config.min_score {
                continue;
            }

            // 閫氳繃 all_triples 閬嶅巻鎵€鏈夌浉閭诲疄浣?            for triple in kg.all_triples() {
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

    // 杞崲涓虹粨鏋?    let mut results: Vec<RippleEntity> = visited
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
// 绀惧尯鍙戠幇 (Simplified Louvain)
// ========================================================================

/// 绀惧尯淇℃伅
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Community {
    /// 绀惧尯 ID
    pub id: usize,
    /// 绀惧尯鍐呯殑瀹炰綋鍒楄〃
    pub members: Vec<String>,
    /// 绀惧尯妯″潡搴﹁础鐚?    pub modularity: f64,
    /// 绀惧尯鎽樿锛堟渶閲嶈鐨勫疄浣擄級
    pub summary_entity: String,
}

/// 绠€鍖?Louvain 绀惧尯鍙戠幇
///
/// 鍩轰簬妯″潡搴︿紭鍖栫殑璐績绠楁硶锛?///   1. 姣忎釜瀹炰綋鍒濆涓轰竴涓ぞ鍖?///   2. 杩唬锛氬皾璇曞皢瀹炰綋绉诲埌鐩搁偦绀惧尯锛岃绠楁ā鍧楀害澧炵泭
///   3. 閲嶅鐩村埌鏃犳敼鍠?///
/// 妯″潡搴?Q = (edges_within - expected_edges) / total_edges
pub fn detect_communities(kg: &KnowledgeGraph) -> Vec<Community> {
    let entities: Vec<String> = kg.entities().into_iter().collect();
    if entities.is_empty() {
        return vec![];
    }

    // 寤虹珛閭绘帴琛?    let entity_set: HashSet<&str> = entities.iter().map(|s| s.as_str()).collect();
    let mut adjacency: HashMap<&str, HashSet<&str>> = HashMap::new();
    for triple in kg.all_triples() {
        if entity_set.contains(triple.subject.as_str()) && entity_set.contains(triple.object.as_str()) {
            adjacency.entry(triple.subject.as_str()).or_default().insert(triple.object.as_str());
            adjacency.entry(triple.object.as_str()).or_default().insert(triple.subject.as_str());
        }
    }

    let n = entities.len();
    let entity_idx: HashMap<&str, usize> = entities.iter().map(|s| s.as_str()).enumerate().map(|(i, s)| (s, i)).collect();

    // 璁＄畻鎬昏竟鏁帮紙鍙屽悜璁℃暟锛岄櫎浠?锛?    let total_edges: f64 = kg.all_triples().len() as f64 / 2.0;
    if total_edges == 0.0 {
        return entities.into_iter().enumerate().map(|(id, e)| Community {
            id,
            members: vec![e],
            modularity: 0.0,
            summary_entity: String::new(),
        }).collect();
    }

    // 鍒濆锛氭瘡涓疄浣撲竴涓ぞ鍖?    let mut community_of: Vec<usize> = (0..n).collect();
    let mut communities: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    // 杩唬浼樺寲锛堟渶澶?10 杞級
    for _ in 0..10 {
        let mut improved = false;

        for i in 0..n {
            let entity_name = entities[i].as_str();
            let current_comm = community_of[i];

            // 璁＄畻褰撳墠绀惧尯鐨勬ā鍧楀害璐＄尞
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

            // 缁熻姣忎釜鐩搁偦绀惧尯涓偦灞呯殑鏁伴噺
            let mut neighbor_comm_counts: HashMap<usize, usize> = HashMap::new();
            for &nb_idx in &neighbors {
                let nb_comm = community_of[nb_idx];
                *neighbor_comm_counts.entry(nb_comm).or_insert(0) += 1;
            }

            // 灏濊瘯绉诲埌鏈€濂界殑鐩搁偦绀惧尯
            let mut best_comm = current_comm;
            let mut best_gain = 0.0;

            // 褰撳墠绀惧尯鍐呯殑杩炴帴鏁?            let current_internal: f64 = neighbors.iter()
                .filter(|&&nb| community_of[nb] == current_comm)
                .count() as f64;

            for (&target_comm, count) in &neighbor_comm_counts {
                if target_comm == current_comm {
                    continue;
                }

                let target_internal = *count as f64;
                // 绠€鍖栨ā鍧楀害澧炵泭 = 鐩爣绀惧尯鍐呯殑杩炴帴 - 褰撳墠绀惧尯鍐呯殑杩炴帴
                let gain = target_internal - current_internal;
                if gain > best_gain {
                    best_gain = gain;
                    best_comm = target_comm;
                }
            }

            if best_comm != current_comm {
                // 绉诲姩瀹炰綋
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

    // 杩囨护绌虹ぞ鍖猴紝鏋勫缓缁撴灉
    let mut result = Vec::new();
    let mut comm_id = 0;
    for members in communities {
        if members.is_empty() {
            continue;
        }

        let member_names: Vec<String> = members.iter().map(|&i| entities[i].clone()).collect();

        // 璁＄畻绀惧尯妯″潡搴?        let internal_edges: f64 = members.iter()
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

        // 鎽樿瀹炰綋锛氳繛鎺ュ害鏈€楂樼殑鎴愬憳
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

    // 鎸夋垚鍛樻暟闄嶅簭鎺掑垪
    result.sort_by(|a, b| b.members.len().cmp(&a.members.len()));
    // 閲嶆柊缂栧彿
    for (i, comm) in result.iter_mut().enumerate() {
        comm.id = i;
    }

    result
}

// ========================================================================
// 鍥炬劅鐭ラ噸鎺掑簭 (Graph-Aware Reranking)
// ========================================================================

/// 閲嶆帓搴忛厤缃?#[derive(Debug, Clone)]
pub struct RerankConfig {
    /// 绀惧尯鍖归厤鍔犳垚
    pub community_boost: f64,
    /// 杩炴帴搴﹀姞鎴愶紙log(degree + 1) * factor锛?    pub degree_boost: f64,
    /// 璺緞楠岃瘉鍔犳垚锛堝疄浣撻棿鏈夎矾寰勬椂 boost锛?    pub path_boost: f64,
    /// 鏈€澶ц矾寰勯獙璇佹繁搴?    pub max_path_depth: usize,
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

/// 鍥炬劅鐭ラ噸鎺掑簭
///
/// 杈撳叆锛歊RF 铻嶅悎缁撴灉 + 鐭ヨ瘑鍥捐氨 + 绀惧尯
/// 杈撳嚭锛氶噸鎺掑簭鍚庣殑缁撴灉
///
/// 澧炲己鍥犵礌锛?///   1. 绀惧尯鍖归厤锛氭枃妗ｅ疄浣撲笌鏌ヨ瀹炰綋鍦ㄥ悓涓€绀惧尯 鈫?boost
///   2. 杩炴帴搴︼細楂樿繛鎺ュ害鐨勫疄浣撴洿鍙潬 鈫?log(degree+1) boost
///   3. 璺緞楠岃瘉锛氭煡璇㈠疄浣撲笌鏂囨。瀹炰綋闂存湁鐭矾寰?鈫?boost
pub fn graph_rerank(
    results: &[(u64, f64)],
    kg: &KnowledgeGraph,
    communities: &[Community],
    query_entities: &[String],
    doc_entity_map: &HashMap<u64, Vec<String>>,
    config: &RerankConfig,
) -> Vec<(u64, f64)> {
    // 鏋勫缓瀹炰綋 鈫?绀惧尯鏄犲皠
    let mut entity_community: HashMap<&str, usize> = HashMap::new();
    for comm in communities {
        for member in &comm.members {
            entity_community.insert(member.as_str(), comm.id);
        }
    }

    // 鏌ヨ瀹炰綋绀惧尯闆嗗悎
    let query_communities: HashSet<usize> = query_entities.iter()
        .filter_map(|e| entity_community.get(e.as_str()).copied())
        .collect();

    let mut reranked: Vec<(u64, f64)> = results.iter().map(|&(id, score)| {
        let mut boost = 0.0;

        if let Some(doc_entities) = doc_entity_map.get(&id) {
            for entity in doc_entities {
                // 鍥犵礌 1锛氱ぞ鍖哄尮閰?                if let Some(&comm_id) = entity_community.get(entity.as_str()) {
                    if query_communities.contains(&comm_id) {
                        boost += config.community_boost;
                    }
                }

                // 鍥犵礌 2锛氳繛鎺ュ害
                let degree = kg.all_triples().iter()
                    .filter(|t| t.subject == *entity || t.object == *entity)
                    .count();
                if degree > 0 {
                    boost += config.degree_boost * (degree as f64 + 1.0).ln();
                }
            }

            // 鍥犵礌 3锛氳矾寰勯獙璇侊紙鏌ヨ瀹炰綋 鈫?鏂囨。瀹炰綋锛?            for qe in query_entities {
                for de in doc_entities {
                    if qe != de {
                        // 妫€鏌ユ槸鍚﹀瓨鍦ㄧ煭璺緞锛圔FS锛?                        if has_path(kg, qe, de, config.max_path_depth) {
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

/// BFS 妫€鏌ヤ袱瀹炰綋闂存槸鍚﹀瓨鍦ㄨ矾寰?fn has_path(kg: &KnowledgeGraph, start: &str, target: &str, max_depth: usize) -> bool {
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
// GraphRAG Engine 鈥?缁熶竴缂栨帓
// ========================================================================

/// GraphRAG 鎼滅储缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRagResult {
    /// 鏂囨。 ID
    pub doc_id: u64,
    /// 鏈€缁堝垎鏁帮紙RRF + 鍥惧寮猴級
    pub score: f64,
    /// 娑夊強鐨勫疄浣撳垪琛?    pub entities: Vec<String>,
    /// 娑夊強鐨勭ぞ鍖?ID
    pub communities: Vec<usize>,
    /// 鍒嗘暟鍒嗚В
    pub score_breakdown: ScoreBreakdown,
}

/// 鍒嗘暟鍒嗚В
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub rrf_score: f64,
    pub graph_boost: f64,
    pub ripple_boost: f64,
}

/// GraphRAG 寮曟搸
///
/// 缁熶竴缂栨帓锛?///   - EntityExtractor: 鏂囨。 鈫?涓夊厓缁?///   - KnowledgeGraph: 涓夊厓缁勫瓨鍌?+ 鎺ㄧ悊
///   - HourglassSketch: 瀹炰綋鐑害杩借釜
///   - VectorStore: 瀹炰綋/鏂囨。鍚戦噺鍖?///   - AutoEmbedManager: 鑷姩宓屽叆
///
/// 鎼滅储娴佺▼锛?///   1. 鏌ヨ鏂囨湰 鈫?瀹炰綋鎶藉彇 鈫?绉嶅瓙瀹炰綋
///   2. 绉嶅瓙瀹炰綋 鈫?璇箟娑熸吉鎵╂暎 鈫?鎵╁睍瀹炰綋闆?///   3. 鍚戦噺鎼滅储 鈫?鍊欓€夋枃妗?///   4. RRF 铻嶅悎锛堟枃鏈?+ 鍚戦噺锛?///   5. 鍥炬劅鐭ラ噸鎺掑簭
///   6. 杩斿洖澧炲己缁撴灉
pub struct GraphRagEngine {
    /// 鐭ヨ瘑鍥捐氨
    kg: KnowledgeGraph,
    /// 瀹炰綋鐑害杩借釜
    sketch: HourglassSketch,
    /// 鍚戦噺瀛樺偍锛堝疄浣撳悜閲忥級
    entity_vectors: VectorStore,
    /// 鏂囨。鍚戦噺瀛樺偍
    doc_vectors: VectorStore,
    /// 鑷姩宓屽叆绠＄悊鍣?    embed_manager: AutoEmbedManager,
    /// 瀹炰綋鎶藉彇鍣?    extractor: EntityExtractor,
    /// 鏂囨。 鈫?瀹炰綋鏄犲皠
    doc_entity_map: HashMap<u64, Vec<String>>,
    /// 瀹炰綋 鈫?鏂囨。鏄犲皠锛堝€掓帓锛?    entity_doc_map: HashMap<String, Vec<u64>>,
    /// 绀惧尯缂撳瓨锛堥渶瑕佹椂閲嶆柊璁＄畻锛?    communities_cache: Vec<Community>,
    /// 绀惧尯缂撳瓨鏄惁鑴?    communities_dirty: bool,
    /// 鍚戦噺缁村害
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

    /// 璁剧疆宓屽叆绠＄悊鍣?    pub fn set_embed_manager(&mut self, manager: AutoEmbedManager) {
        self.dim = manager.dimension().max(self.dim);
        self.embed_manager = manager;
    }

    /// 鎻掑叆鏂囨。
    ///
    /// 娴佺▼锛?    ///   1. 瀹炰綋鎶藉彇 鈫?涓夊厓缁?    ///   2. 涓夊厓缁?鈫?鐭ヨ瘑鍥捐氨
    ///   3. 瀹炰綋 鈫?鍚戦噺鍖?+ 瀛樺偍
    ///   4. 鏂囨。 鈫?鍚戦噺鍖?+ 瀛樺偍
    ///   5. 鏇存柊鏄犲皠鍏崇郴
    ///   6. 鏇存柊鐑害杩借釜
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        // 1. 瀹炰綋鎶藉彇
        let triples = self.extractor.extract(text, Some(doc_id));

        // 2. 鏀堕泦鍞竴瀹炰綋
        let mut entities: Vec<String> = Vec::new();
        for triple in &triples {
            // 鎻掑叆鍒扮煡璇嗗浘璋?            self.kg.add_triple(Triple::new(
                &triple.subject,
                &triple.predicate,
                &triple.object,
            ));

            // 鏇存柊鐑害
            self.sketch.add_edge(&triple.subject, &triple.object, 1);

            if !entities.contains(&triple.subject) {
                entities.push(triple.subject.clone());
            }
            if !entities.contains(&triple.object) {
                entities.push(triple.object.clone());
            }
        }

        // 3. 瀹炰綋鍚戦噺鍖?        for entity in &entities {
            let vec = self.embed_manager.embed(entity);
            if !vec.is_empty() {
                let eid = entity_hash(entity);
                self.entity_vectors.insert(eid, vec, Some(entity.clone()));
            }

            // 瀹炰綋 鈫?鏂囨。鏄犲皠
            self.entity_doc_map
                .entry(entity.clone())
                .or_default()
                .push(doc_id);
        }

        // 4. 鏂囨。鍚戦噺鍖?        let doc_vec = self.embed_manager.embed(text);
        if !doc_vec.is_empty() {
            self.doc_vectors.insert(doc_id, doc_vec, None);
        }

        // 5. 鏂囨。 鈫?瀹炰綋鏄犲皠
        self.doc_entity_map.insert(doc_id, entities);

        // 6. 鏍囪绀惧尯缂撳瓨鑴?        self.communities_dirty = true;
    }

    /// GraphRAG 鎼滅储
    ///
    /// 瀹屾暣娴佺▼锛?    ///   1. 鏌ヨ瀹炰綋鎶藉彇
    ///   2. 璇箟娑熸吉鎵╁睍
    ///   3. 鍚戦噺鎼滅储
    ///   4. 瀹炰綋鍖归厤鎼滅储
    ///   5. RRF 铻嶅悎
    ///   6. 鍥炬劅鐭ラ噸鎺掑簭
    pub fn search(&mut self, query: &str, k: usize) -> Vec<GraphRagResult> {
        // 1. 鏌ヨ瀹炰綋鎶藉彇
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

        // 濡傛灉娌℃湁鎶藉彇鍒板疄浣擄紝浣跨敤鏌ヨ鏂囨湰鏈韩浣滀负绉嶅瓙
        if seed_entities.is_empty() {
            let tokens: Vec<&str> = query.split_whitespace().take(3).collect();
            seed_entities = tokens.iter().map(|t| t.to_lowercase()).collect();
        }

        // 2. 璇箟娑熸吉鎵╁睍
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

        // 鏋勫缓娑熸吉鍒嗘暟鏄犲皠
        let ripple_scores: HashMap<&str, f64> = ripple_entities.iter()
            .map(|r| (r.entity.as_str(), r.ripple_score))
            .collect();

        // 3. 鍚戦噺鎼滅储
        let query_vec = self.embed_manager.embed(query);
        let vector_results: Vec<(u64, f64)> = if !query_vec.is_empty() {
            self.doc_vectors.search(&query_vec, k * 3)
                .into_iter()
                .map(|r| (r.id, r.score as f64))
                .collect()
        } else {
            vec![]
        };

        // 4. 瀹炰綋鍖归厤鎼滅储锛堝€掓帓绱㈠紩锛?        let mut entity_scores: HashMap<u64, f64> = HashMap::new();
        for entity in &expanded_entities {
            if let Some(doc_ids) = self.entity_doc_map.get(entity) {
                let ripple = ripple_scores.get(entity.as_str()).copied().unwrap_or(0.5);
                for &doc_id in doc_ids {
                    *entity_scores.entry(doc_id).or_insert(0.0) += ripple;
                }
            }
        }
        let entity_results: Vec<(u64, f64)> = entity_scores.into_iter().collect();

        // 5. RRF 铻嶅悎锛堝悜閲?+ 瀹炰綋鍖归厤锛?        let fused = super::bm25::reciprocal_rank_fusion(
            &entity_results.iter().map(|&(id, score)| (id, score as f32)).collect::<Vec<_>>(),
            &vector_results.iter().map(|&(id, score)| (id, score as f32)).collect::<Vec<_>>(),
            &super::bm25::RrfParams::default(),
        );

        // 6. 鍥炬劅鐭ラ噸鎺掑簭
        let communities = self.get_communities();
        let reranked = graph_rerank(
            &fused,
            &self.kg,
            &communities,
            &seed_entities,
            &self.doc_entity_map,
            &RerankConfig::default(),
        );

        // 鏋勫缓鏈€缁堢粨鏋?        let entity_community_map = build_entity_community_map(&communities);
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

    /// 鑾峰彇绀惧尯锛堝甫缂撳瓨锛?    pub fn get_communities(&mut self) -> Vec<Community> {
        if self.communities_dirty {
            self.communities_cache = detect_communities(&self.kg);
            self.communities_dirty = false;
        }
        self.communities_cache.clone()
    }

    /// 鑾峰彇鐭ヨ瘑鍥捐氨缁熻
    pub fn kg_stats(&self) -> super::kg_reasoner::KgStats {
        self.kg.stats()
    }

    /// 鑾峰彇鐑害杩借釜缁熻
    pub fn hotspot_stats(&self) -> (u64, usize) {
        (self.sketch.edge_count(), self.sketch.node_count())
    }

    /// 鑾峰彇鏂囨。鏁伴噺
    pub fn doc_count(&self) -> usize {
        self.doc_entity_map.len()
    }

    /// 鑾峰彇娑熸吉鎼滅储锛堟毚闇茬粰澶栭儴浣跨敤锛?    pub fn ripple_search(&self, seeds: &[String], config: &RippleConfig) -> Vec<RippleEntity> {
        semantic_ripple(&self.kg, &self.sketch, seeds, config)
    }

    /// 鑾峰彇瀹炰綋 鈫?鏂囨。鏄犲皠
    pub fn entity_docs(&self, entity: &str) -> Vec<u64> {
        self.entity_doc_map.get(entity).cloned().unwrap_or_default()
    }

    /// 鑾峰彇鎵€鏈夊疄浣?    pub fn all_entities(&self) -> Vec<String> {
        self.entity_doc_map.keys().cloned().collect()
    }
}

/// 瀹炰綋鍚嶅搱甯屼负 u64 ID锛堢敤浜庡悜閲忓瓨鍌級
fn entity_hash(entity: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in entity.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    // 纭繚涓嶄笌鏂囨。 ID 鍐茬獊锛堥珮浣嶇疆 1锛?    hash | (1u64 << 63)
}

/// 鏋勫缓瀹炰綋 鈫?绀惧尯鏄犲皠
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
// DSQP 鍝嶅簲鏋勫缓
// ========================================================================

/// 鏋勫缓 GraphRAG 鎼滅储鍝嶅簲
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

/// 鏋勫缓绀惧尯鍒楄〃鍝嶅簲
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
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_entity_extractor_basic() {
        let extractor = EntityExtractor::with_default();
        let triples = extractor.extract("machine learning uses neural networks", None);

        // 搴旇鏈夊叡鐜颁笁鍏冪粍
        assert!(!triples.is_empty(), "should extract some triples");

        // 妫€鏌ュ叡鐜板叧绯?        let co_occurs: Vec<_> = triples.iter()
            .filter(|t| t.predicate == "co_occurs_with")
            .collect();
        assert!(!co_occurs.is_empty(), "should have co-occurrence triples");
    }

    #[test]
    fn test_entity_extractor_pattern() {
        let extractor = EntityExtractor::with_default();
        let triples = extractor.extract("rust uses ownership model", None);

        // "uses" 鏄厤缃腑鐨勫姩璇嶆ā寮?        let uses_triples: Vec<_> = triples.iter()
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

        // 妫€鏌?doc_id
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

        // 搴旇鎵╂暎鍒?entity_b, entity_c, entity_d
        let entities: Vec<&str> = result.iter().map(|r| r.entity.as_str()).collect();
        assert!(entities.contains(&"entity_b"), "should reach entity_b");
        assert!(entities.contains(&"entity_c"), "should reach entity_c");

        // 绉嶅瓙鍒嗘暟搴旀渶楂?        assert!(result[0].entity == "entity_a" || result[0].ripple_score >= result.last().map(|r| r.ripple_score).unwrap_or(0.0));
    }

    #[test]
    fn test_semantic_ripple_hotspot_boost() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("seed", "rel", "normal"));
        kg.add_triple(Triple::new("seed", "rel", "hot_entity"));

        let mut sketch = HourglassSketch::with_default();
        // 灏?hot_entity 鏍囪涓虹儹鐐?        for _ in 0..20 {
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
        // 绀惧尯 1: A-B-C 浜掔浉鍏宠仈
        kg.add_triple(Triple::new("A", "rel", "B"));
        kg.add_triple(Triple::new("B", "rel", "C"));
        kg.add_triple(Triple::new("A", "rel", "C"));

        // 绀惧尯 2: D-E-F 浜掔浉鍏宠仈
        kg.add_triple(Triple::new("D", "rel", "E"));
        kg.add_triple(Triple::new("E", "rel", "F"));
        kg.add_triple(Triple::new("D", "rel", "F"));

        // 寮辫繛鎺?        kg.add_triple(Triple::new("C", "weak", "D"));

        let communities = detect_communities(&kg);

        assert!(!communities.is_empty(), "should detect communities");
        // 搴旇鑷冲皯鍙戠幇 2 涓ぞ鍖?        assert!(communities.len() >= 2, "should have at least 2 communities, got {}", communities.len());
    }

    #[test]
    fn test_community_detection_single() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("X", "rel", "Y"));

        let communities = detect_communities(&kg);
        // 2 涓疄浣?1 鏉¤竟锛屽彲鑳芥槸 1 涓垨 2 涓ぞ鍖?        assert!(!communities.is_empty());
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

        // doc 1 搴旇琚?boost锛堝寘鍚煡璇㈠疄浣?"rust"锛屼笖鍦ㄥ悓涓€绀惧尯锛?        let doc1_score = reranked.iter().find(|(id, _)| *id == 1).map(|&(_, s)| s).unwrap_or(0.0);
        let doc2_score = reranked.iter().find(|(id, _)| *id == 2).map(|&(_, s)| s).unwrap_or(0.0);
        assert!(doc1_score > doc2_score, "doc 1 should be boosted: {} vs {}", doc1_score, doc2_score);
    }

    #[test]
    fn test_graph_rag_engine_insert_and_search() {
        let mut engine = GraphRagEngine::new(32);

        // 鎻掑叆鏂囨。
        engine.insert_doc(1, "machine learning uses neural networks for deep learning");
        engine.insert_doc(2, "rust programming language uses ownership model");
        engine.insert_doc(3, "database contains records and uses indexing");
        engine.insert_doc(4, "neural networks enables machine learning applications");
        engine.insert_doc(5, "deep learning is part of machine learning");

        assert!(engine.doc_count() >= 5);
        assert!(engine.kg_stats().num_triples > 0, "should have extracted triples");

        // 鎼滅储
        let results = engine.search("machine learning neural networks", 3);
        assert!(!results.is_empty(), "should return results");

        // doc 1 鍜?doc 4 搴旇鍦ㄧ粨鏋滀腑锛堥兘鍖呭惈 machine learning + neural networks锛?        let found_ids: Vec<u64> = results.iter().map(|r| r.doc_id).collect();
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

        // 鑷冲皯鏈?"rust/ownership" 绀惧尯鍜?"database/b-tree" 绀惧尯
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
            // 搴旇鏈夊垎鏁板垎瑙?            assert!(results[0].score > 0.0);
            assert!(results[0].score_breakdown.rrf_score >= 0.0);
        }
    }

    #[test]
    fn test_entity_hash_unique() {
        let h1 = entity_hash("rust");
        let h2 = entity_hash("python");
        assert_ne!(h1, h2, "different entities should have different hashes");

        // 楂樹綅搴旇琚缃紙閬垮厤涓庢枃妗?ID 鍐茬獊锛?        assert!(h1 & (1u64 << 63) != 0);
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

        // 鐩稿悓涓夊厓缁勫簲璇ヨ鍘婚噸
        let mut unique_keys = HashSet::new();
        for t in &triples {
            let key = (t.subject.clone(), t.predicate.clone(), t.object.clone());
            assert!(unique_keys.insert(key), "should not have duplicate triples");
        }
    }
}
