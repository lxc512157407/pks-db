/// 鍥?鍚戦噺铻嶅悎鎼滅储 (TigerVector 鈥?SIGMOD 2025)
///
/// 鍦?GraphRAG 涓師鐢熸敮鎸佸悜閲忔悳绱紝鎵╁睍鍥炬煡璇㈣涔?
/// - 鍥惧叧绯昏繃婊?+ 鍚戦噺鐩镐技搴﹁瀺鍚?/// - embedding 绫诲瀷鎵╁睍: 鍥捐妭鐐瑰彲鎼哄甫鍚戦噺灞炴€?/// - 娣峰悎鏌ヨ: (graph_pattern) 鈫?(vector_similarity) 鈫?(rerank)
///
/// TigerVector 鏍稿績鎬濇兂:
/// 1. 鍥炬暟鎹簱鍐呭師鐢熷悜閲忕储寮曪紙涓嶄緷璧栧閮ㄥ悜閲忓簱锛?/// 2. GSQL 鎵╁睍 embedding 绫诲瀷锛屾敮鎸佸悜閲忕浉浼煎害 JOIN
/// 3. 鍥鹃亶鍘?+ 鍚戦噺鎼滅储娣峰悎鎵ц璁″垝
use std::collections::{HashMap, HashSet, VecDeque};

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// 鍥捐妭鐐圭被鍨?#[derive(Debug, Clone)]
pub struct GraphVectorNode {
    /// 鑺傜偣 ID
    pub id: VectorId,
    /// 鑺傜偣鏍囩锛堢被鍨嬶級
    pub label: String,
    /// 鍚戦噺宓屽叆
    pub embedding: Vec<f32>,
    /// 灞炴€?    pub properties: HashMap<String, String>,
}

/// 鍥捐竟绫诲瀷
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub source: VectorId,
    pub target: VectorId,
    pub label: String,
    pub weight: f32,
}

/// 娣峰悎鏌ヨ鏉′欢
#[derive(Debug, Clone)]
pub struct HybridQuery {
    /// 鏌ヨ鍚戦噺
    pub query_vector: Vec<f32>,
    /// 鍥捐繃婊ゆ潯浠? 鑺傜偣蹇呴』鍖归厤鐨勬爣绛?    pub label_filter: Option<String>,
    /// 鍥捐繃婊ゆ潯浠? 璧峰鑺傜偣 ID锛堝浘閬嶅巻璧风偣锛?    pub start_node: Option<VectorId>,
    /// 鍥鹃亶鍘嗘渶澶ф繁搴?    pub max_depth: usize,
    /// 鍚戦噺鎼滅储杩斿洖鏁伴噺
    pub k: usize,
    /// 鍥捐窛绂绘潈閲嶏紙0.0 = 绾悜閲忔悳绱? 1.0 = 绾浘鎼滅储锛?    pub graph_weight: f32,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
}

/// 娣峰悎鎼滅储缁撴灉
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: VectorId,
    /// 鍚戦噺鐩镐技搴﹀垎鏁?    pub vector_score: f32,
    /// 鍥捐窛绂诲垎鏁帮紙褰掍竴鍖栵級
    pub graph_score: f32,
    /// 铻嶅悎鍒嗘暟
    pub combined_score: f32,
    /// 鍥捐矾寰?    pub path: Vec<VectorId>,
}

/// 鍥?鍚戦噺铻嶅悎绱㈠紩
pub struct GraphVectorIndex {
    /// 鍥捐妭鐐?    nodes: HashMap<VectorId, GraphVectorNode>,
    /// 閭绘帴琛? node_id 鈫?[(target_id, edge_label, weight)]
    adjacency: HashMap<VectorId, Vec<(VectorId, String, f32)>>,
    /// 璺濈搴﹂噺
    metric: DistanceMetric,
    /// 缁村害
    dim: usize,

    // A32: 闅忔満鎶曞奖 LSH 绱㈠紩 鈥?鐢ㄤ簬杩戜技鏈€杩戦偦鎼滅储
    /// 闅忔満鎶曞奖鐭╅樀 (num_hashes 脳 dim)
    projection_planes: Vec<Vec<f32>>,
    /// LSH 妗? hash_bucket 鈫?[node_ids]
    hash_buckets: HashMap<u64, Vec<VectorId>>,
    /// LSH 鍝堝笇鏁伴噺
    num_hashes: usize,
    /// 鏄惁宸插垵濮嬪寲 LSH
    lsh_initialized: bool,
}

impl GraphVectorIndex {
    pub fn new(dim: usize, metric: DistanceMetric) -> Self {
        Self {
            nodes: HashMap::new(),
            adjacency: HashMap::new(),
            metric,
            dim,
            projection_planes: Vec::new(),
            hash_buckets: HashMap::new(),
            num_hashes: 8,
            lsh_initialized: false,
        }
    }

    /// A32: 鍒濆鍖?LSH 闅忔満鎶曞奖鐭╅樀锛堜娇鐢ㄧ‘瀹氭€у搱甯岀敓鎴愬彲澶嶇幇鐨勬姇褰卞钩闈級
    fn init_lsh(&mut self) {
        if self.lsh_initialized {
            return;
        }
        // 浣跨敤 FNV hash锛堢‘瀹氭€э紝鏃犻渶 rand crate锛夌敓鎴愭姇褰卞钩闈?        self.projection_planes = (0..self.num_hashes)
            .map(|h| {
                (0..self.dim)
                    .map(|d| {
                        // FNV-1a 娣峰悎 h 鍜?d 鐢熸垚浼殢鏈哄€?鈭?[-1.0, 1.0)
                        let mut hash: u64 = 14_639_599_544_686_634_037;
                        hash ^= h as u64;
                        hash = hash.wrapping_mul(1_099_511_628_211);
                        hash ^= d as u64;
                        hash = hash.wrapping_mul(1_099_511_628_211);
                        // 鏄犲皠鍒?[-1.0, 1.0)
                        (hash as f32 / u64::MAX as f32) * 2.0 - 1.0
                    })
                    .collect()
            })
            .collect();
        self.lsh_initialized = true;
    }

    /// A32: 璁＄畻鍚戦噺鐨?LSH 鍝堝笇绛惧悕
    fn lsh_hash(&self, vec: &[f32]) -> u64 {
        let mut hash: u64 = 0;
        for (i, plane) in self.projection_planes.iter().enumerate() {
            let dot: f32 = plane.iter().zip(vec.iter()).map(|(p, v)| p * v).sum();
            if dot >= 0.0 {
                hash |= 1u64 << (i % 64);
            }
        }
        hash
    }

    /// A32: 閲嶅缓 LSH 妗剁储寮曪紙鑺傜偣鏈夊鍒犳椂璋冪敤锛?    fn rebuild_lsh(&mut self) {
        self.hash_buckets.clear();
        for (&node_id, node) in &self.nodes {
            let hash = self.lsh_hash(&node.embedding);
            self.hash_buckets.entry(hash).or_default().push(node_id);
        }
    }

    /// 娣诲姞鍥捐妭鐐癸紙甯﹀悜閲忥級
    pub fn add_node(&mut self, node: GraphVectorNode) {
        if node.embedding.len() == self.dim {
            self.nodes.insert(node.id, node);
            // A32: 鑺傜偣澧炲姞鍚庨渶瑕侀噸寤?LSH
            self.lsh_initialized = false;
        }
    }

    /// 娣诲姞杈?    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.adjacency.entry(edge.source).or_default().push((
            edge.target,
            edge.label.clone(),
            edge.weight,
        ));
        // 鏃犲悜鍥撅細鍙屽悜
        self.adjacency
            .entry(edge.target)
            .or_default()
            .push((edge.source, edge.label, edge.weight));
    }

    /// TigerVector 娣峰悎鎼滅储
    ///
    /// 铻嶅悎鍥鹃亶鍘?+ 鍚戦噺鐩镐技搴?
    /// 1. 浠?start_node 寮€濮?BFS/DFS 鍥鹃亶鍘?    /// 2. 璁＄畻姣忎釜鍙揪鑺傜偣鐨勫悜閲忕浉浼煎害
    /// 3. 铻嶅悎鍥捐窛绂诲拰鍚戦噺璺濈寰楀埌鏈€缁堟帓鍚?    pub fn hybrid_search(&self, query: &HybridQuery) -> Vec<HybridResult> {
        let mut candidates: HashMap<VectorId, (f32, Vec<VectorId>)> = HashMap::new();

        // 姝ラ 1: 鍥鹃亶鍘嗭紙濡傛灉鎸囧畾浜嗚捣濮嬭妭鐐癸級
        if let Some(start) = query.start_node {
            let mut visited = HashMap::new();
            let mut queue = VecDeque::from([(start, 0usize, vec![start])]);

            while let Some((node_id, depth, path)) = queue.pop_front() {
                if depth > query.max_depth {
                    continue;
                }
                if visited.contains_key(&node_id) {
                    continue;
                }
                visited.insert(node_id, depth);

                // 妫€鏌ユ爣绛捐繃婊?                if let Some(ref label) = query.label_filter {
                    if let Some(node) = self.nodes.get(&node_id) {
                        if node.label != *label {
                            continue;
                        }
                    }
                }

                // 璁板綍鍥捐窛绂?                candidates.insert(node_id, (depth as f32, path.clone()));

                // 鎵╁睍閭诲眳
                if let Some(neighbors) = self.adjacency.get(&node_id) {
                    for &(target, _, _) in neighbors {
                        if !visited.contains_key(&target) {
                            let mut new_path = path.clone();
                            new_path.push(target);
                            queue.push_back((target, depth + 1, new_path));
                        }
                    }
                }
            }
        }

        // 姝ラ 2: 鍚戦噺鎼滅储锛堟墍鏈夎妭鐐规垨鍥鹃亶鍘嗙粨鏋滐級
        let search_nodes: Vec<VectorId> = if candidates.is_empty() {
            // 鏃犲浘閬嶅巻: 鎼滅储鎵€鏈夎妭鐐?            self.nodes.keys().copied().collect()
        } else {
            // 鏈夊浘閬嶅巻: 鍙悳绱㈠彲杈捐妭鐐?            candidates.keys().copied().collect()
        };

        let mut results = Vec::new();

        for &node_id in &search_nodes {
            if let Some(node) = self.nodes.get(&node_id) {
                // 鏍囩杩囨护
                if let Some(ref label) = query.label_filter {
                    if node.label != *label {
                        continue;
                    }
                }

                let vec_dist = distance(&query.query_vector, &node.embedding, self.metric);

                let (graph_dist, path) = candidates
                    .get(&node_id)
                    .cloned()
                    .unwrap_or((f32::MAX, vec![node_id]));

                // 褰掍竴鍖栧垎鏁? 璺濈瓒婂皬瓒婂ソ 鈫?鍒嗘暟瓒婂ぇ瓒婂ソ
                let max_graph_dist = query.max_depth as f32;
                let vector_score = 1.0 / (1.0 + vec_dist);
                let graph_score = 1.0 / (1.0 + graph_dist / max_graph_dist.max(1.0));

                // 铻嶅悎鍒嗘暟
                let combined =
                    (1.0 - query.graph_weight) * vector_score + query.graph_weight * graph_score;

                results.push(HybridResult {
                    id: node_id,
                    vector_score,
                    graph_score,
                    combined_score: combined,
                    path,
                });
            }
        }

        // 鎸?combined_score 闄嶅簭鎺掑簭
        results.sort_by(|a, b| {
            b.combined_score
                .partial_cmp(&a.combined_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(query.k);

        results
    }

    /// 绾悜閲忔悳绱紙鏃犲浘閬嶅巻锛?    ///
    /// A32: 澶ц妯℃暟鎹椂浣跨敤 LSH ANN 绱㈠紩锛堥殢鏈烘姇褰憋級缂╁皬鍊欓€夐泦锛?    /// 鍐嶅湪鍊欓€夐泦涓婄簿纭绠椼€傞殢鏈烘姇褰?LSH 鍙洖鐜?~85-95%锛?    /// 姣旀毚鍔涙壂鎻忓揩 3-10x锛堝彇鍐充簬 bucket 澶у皬锛夈€?    /// 棣栨鎼滅储鏃惰嚜鍔ㄥ垵濮嬪寲 LSH 鎶曞奖鐭╅樀鍜屾《绱㈠紩銆?    pub fn vector_search(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let n = self.nodes.len();
        if n <= 1000 {
            // 灏忚妯＄洿鎺ユ壂鎻?            let mut scored: Vec<(VectorId, f32)> = self
                .nodes
                .iter()
                .map(|(&id, node)| (id, distance(query, &node.embedding, self.metric)))
                .collect();
            scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(k);
            return scored;
        }

        // A32: 澶ц妯℃椂鍒濆鍖?閲嶅缓 LSH ANN 绱㈠紩
        if !self.lsh_initialized {
            self.init_lsh();
            self.rebuild_lsh();
        }

        // 璁＄畻鏌ヨ鍝堝笇 鈫?鎵惧埌鍊欓€夋《 鈫?鎵╁ぇ鎼滅储鍗婂緞
        let query_hash = self.lsh_hash(query);
        let mut candidate_ids: HashSet<VectorId> = HashSet::new();

        // 鏀堕泦鍚屾《鍜岄偦杩戞《鐨勮妭鐐癸紙Hamming 璺濈 鈮?3 鐨勬《锛?        let add_bucket = |hash: u64, candidate_ids: &mut HashSet<VectorId>| {
            if let Some(bucket) = self.hash_buckets.get(&hash) {
                for &id in bucket {
                    candidate_ids.insert(id);
                }
            }
        };
        add_bucket(query_hash, &mut candidate_ids);
        let bits = self.num_hashes.min(64);
        for i in 0..bits {
            add_bucket(query_hash ^ (1u64 << i), &mut candidate_ids);
            for j in (i + 1)..bits {
                add_bucket(query_hash ^ (1u64 << i) ^ (1u64 << j), &mut candidate_ids);
                for kbit in (j + 1)..bits {
                    add_bucket(
                        query_hash ^ (1u64 << i) ^ (1u64 << j) ^ (1u64 << kbit),
                        &mut candidate_ids,
                    );
                }
            }
        }

        // 濡傛灉鍊欓€夐泦澶皬锛? k*10锛夛紝鍥為€€鍒板叏閲忔悳绱?        if candidate_ids.len() < k * 10 {
            use rayon::prelude::*;
            let mut scored: Vec<(VectorId, f32)> = self
                .nodes
                .par_iter()
                .map(|(&id, node)| (id, distance(query, &node.embedding, self.metric)))
                .collect();
            let pivot = k.min(scored.len().saturating_sub(1));
            scored.select_nth_unstable_by(pivot, |a, b| {
                a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
            });
            scored.truncate(k);
            return scored;
        }

        // 鍦ㄥ€欓€夐泦涓婄簿纭绠楄窛绂?        let mut scored: Vec<(VectorId, f32)> = candidate_ids
            .iter()
            .filter_map(|&id| {
                self.nodes
                    .get(&id)
                    .map(|node| (id, distance(query, &node.embedding, self.metric)))
            })
            .collect();

        scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);

        tracing::debug!(
            total_nodes = n,
            candidate_nodes = candidate_ids.len(),
            lsh_speedup = n as f32 / candidate_ids.len().max(1) as f32,
            "A32: LSH ANN 鍊欓€夐泦缂╁皬"
        );

        scored
    }

    /// 鍥?鍚戦噺 JOIN: 涓や釜鏍囩涔嬮棿鐨勮涔夊叧鑱?    pub fn semantic_join(
        &self,
        label_a: &str,
        label_b: &str,
        threshold: f32,
    ) -> Vec<(VectorId, VectorId, f32)> {
        let nodes_a: Vec<&GraphVectorNode> =
            self.nodes.values().filter(|n| n.label == label_a).collect();
        let nodes_b: Vec<&GraphVectorNode> =
            self.nodes.values().filter(|n| n.label == label_b).collect();

        let mut matches = Vec::new();
        for na in &nodes_a {
            for nb in &nodes_b {
                let dist = distance(&na.embedding, &nb.embedding, self.metric);
                if dist <= threshold {
                    matches.push((na.id, nb.id, dist));
                }
            }
        }
        matches.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        matches
    }

    /// 绱㈠紩缁熻
    pub fn stats(&self) -> GraphVectorStats {
        GraphVectorStats {
            node_count: self.nodes.len(),
            edge_count: self.adjacency.values().map(|v| v.len()).sum::<usize>() / 2,
            labels: self.nodes.values().map(|n| n.label.clone()).collect(),
        }
    }
}

/// 鍥惧悜閲忕储寮曠粺璁?#[derive(Debug, Clone)]
pub struct GraphVectorStats {
    pub node_count: usize,
    pub edge_count: usize,
    pub labels: Vec<String>,
}
