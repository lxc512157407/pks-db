/// HNSW (Hierarchical Navigable Small World) 鍚戦噺绱㈠紩
///
/// 鐢ㄤ簬 AI Agent 鐨勮涔夋悳绱㈠拰鐩镐技搴︽绱€傜函 Rust 鑷爺瀹炵幇銆?///
/// 鏍稿績绠楁硶锛?/// - 澶氬眰鍥剧粨鏋勶紝涓婂眰绋€鐤忎笅灞傚瘑闆?/// - 鎻掑叆鏃朵粠椤跺眰閫愬眰鍚戜笅鎵炬渶杩戦偦锛屾瘡灞傝椽蹇冩悳绱?/// - 鏌ヨ鏃跺悓鐞嗭紝浠庡叆鍙ｇ偣閫愬眰涓嬮檷锛屽簳灞傚仛 beam search
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Ordering;

// ========================================================================
// 璺濈搴﹂噺
// ========================================================================

/// 璺濈搴﹂噺绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 浣欏鸡璺濈 = 1 - cos(a,b)
    Cosine,
    /// L2 娆у嚑閲屽緱璺濈
    L2,
}

/// 璁＄畻涓や釜鍚戦噺涔嬮棿鐨勮窛绂伙紙SIMD 浼樺寲锛?pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    match metric {
        DistanceMetric::Cosine => distance_cosine_simd(a, b),
        DistanceMetric::L2 => distance_l2_simd(a, b),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_l2_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    
    let n = a.len();
    let mut sum = _mm256_setzero_ps();
    let mut i = 0;
    
    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        let diff = _mm256_sub_ps(va, vb);
        let sq = _mm256_mul_ps(diff, diff);
        sum = _mm256_add_ps(sum, sq);
        i += 8;
    }
    
    let mut result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(result.as_mut_ptr(), sum);
    let mut final_sum = result.iter().sum::<f32>();
    
    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }
    
    final_sum.sqrt()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_cosine_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    
    let n = a.len();
    let mut dot = _mm256_setzero_ps();
    let mut norm_a = _mm256_setzero_ps();
    let mut norm_b = _mm256_setzero_ps();
    let mut i = 0;
    
    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
        norm_a = _mm256_add_ps(norm_a, _mm256_mul_ps(va, va));
        norm_b = _mm256_add_ps(norm_b, _mm256_mul_ps(vb, vb));
        i += 8;
    }
    
    let mut dot_result: [f32; 8] = [0.0; 8];
    let mut norm_a_result: [f32; 8] = [0.0; 8];
    let mut norm_b_result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
    _mm256_storeu_ps(norm_a_result.as_mut_ptr(), norm_a);
    _mm256_storeu_ps(norm_b_result.as_mut_ptr(), norm_b);
    
    let mut final_dot = dot_result.iter().sum::<f32>();
    let mut final_norm_a = norm_a_result.iter().sum::<f32>().sqrt();
    let mut final_norm_b = norm_b_result.iter().sum::<f32>().sqrt();
    
    while i < n {
        final_dot += a[i] * b[i];
        final_norm_a += a[i] * a[i];
        final_norm_b += b[i] * b[i];
        i += 1;
    }
    
    final_norm_a = final_norm_a.sqrt();
    final_norm_b = final_norm_b.sqrt();
    
    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

fn distance_l2_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe { return distance_l2_simd_avx2(a, b); }
        }
    }
    
    a.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()
}

fn distance_cosine_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe { return distance_cosine_simd_avx2(a, b); }
        }
    }
    
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 { return 1.0; }
    1.0 - dot / (norm_a * norm_b)
}

/// 褰掍竴鍖栧悜閲忓埌鍗曚綅闀垮害
pub fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vec.iter_mut() { *v /= norm; }
    }
}

// ========================================================================
// 浼樺厛闃熷垪杈呭姪绫诲瀷
// ========================================================================

/// 鏈€澶у爢鑺傜偣锛堣窛绂绘渶澶у湪椤讹級锛岀敤浜?result 闆嗗悎锛屼繚鐣欐渶杩戠殑 ef 涓?#[derive(Debug, Clone, Copy)]
struct DistNode {
    dist: f32,
    node_id: u32,
}

impl PartialEq for DistNode { fn eq(&self, o: &Self) -> bool { self.dist == o.dist && self.node_id == o.node_id } }
impl Eq for DistNode {}
impl PartialOrd for DistNode {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) }
}
impl Ord for DistNode {
    fn cmp(&self, o: &Self) -> Ordering {
        // 姝ｅ簭锛氬ぇ璺濈 鈫?澶?Ord 鈫?鍫嗛《銆俻op 杩斿洖鏈€杩滆窛绂汇€?        self.dist.partial_cmp(&o.dist).unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
    }
}

/// 鏈€灏忓爢鑺傜偣锛堣窛绂绘渶灏忓湪椤讹級锛岀敤浜庡€欓€夐泦鍚堬紝浼樺厛鎺㈢储鏈€杩戦偦
#[derive(Debug, Clone, Copy)]
struct DistNodeMin {
    dist: f32,
    node_id: u32,
}

impl PartialEq for DistNodeMin { fn eq(&self, o: &Self) -> bool { self.dist == o.dist && self.node_id == o.node_id } }
impl Eq for DistNodeMin {}
impl PartialOrd for DistNodeMin {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) }
}
impl Ord for DistNodeMin {
    fn cmp(&self, o: &Self) -> Ordering {
        // 鍙嶅簭锛氬皬璺濈 鈫?澶?Ord 鈫?鍫嗛《銆俻op 杩斿洖鏈€杩戣窛绂汇€?        o.dist.partial_cmp(&self.dist).unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}

// ========================================================================
// HNSW 绱㈠紩
// ========================================================================

/// 澶栭儴鍚戦噺 ID
pub type VectorId = u64;
/// 鍐呴儴鑺傜偣 ID
type NodeId = u32;

/// HNSW 鍥句腑鐨勪竴涓妭鐐?#[derive(Debug, Clone)]
struct HnswNode {
    id: VectorId,
    vector: Vec<f32>,
    /// 姣忓眰閭诲眳: neighbors[layer] = Vec<NodeId>
    neighbors: Vec<Vec<NodeId>>,
    level: usize,
}

/// HNSW 閰嶇疆
#[derive(Debug, Clone)]
pub struct HnswConfig {
    pub m: usize,
    pub m0: usize,
    pub ef_construction: usize,
    pub ef_search: usize,
    pub level_mult: f64,
    pub metric: DistanceMetric,
    pub dim: usize,
}

impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16, m0: 32,
            ef_construction: 200, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
            dim: 128,
        }
    }
}

/// HNSW 鍚戦噺绱㈠紩
pub struct HnswIndex {
    nodes: Vec<Option<HnswNode>>,
    id_map: HashMap<VectorId, NodeId>,
    entry_point: Option<NodeId>,
    max_level: usize,
    config: HnswConfig,
    free_list: Vec<NodeId>,
}

impl HnswIndex {
    pub fn new(config: HnswConfig) -> Self {
        Self {
            nodes: Vec::new(),
            id_map: HashMap::new(),
            entry_point: None,
            max_level: 0,
            config,
            free_list: Vec::new(),
        }
    }

    /// 鎻掑叆鍚戦噺
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        let level = self.random_level();
        let nid = self.alloc_node_id();
        let node = HnswNode {
            id,
            vector: vector.clone(),
            neighbors: (0..=level).map(|_| Vec::new()).collect(),
            level,
        };

        if (nid as usize) < self.nodes.len() {
            self.nodes[nid as usize] = Some(node);
        } else {
            debug_assert_eq!(nid as usize, self.nodes.len());
            self.nodes.push(Some(node));
        }
        self.id_map.insert(id, nid);

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => {
                self.entry_point = Some(nid);
                self.max_level = level;
                return;
            }
        };

        // 浠庨《灞傚悜涓嬫悳绱㈡渶杩戦偦鍏ュ彛
        let mut curr_ep = ep;
        for l in ((level + 1)..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(&vector, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 浠?min(level, max_level) 鍒?0 灞傛彃鍏ヨ繛鎺?        for l in (0..=level.min(self.max_level)).rev() {
            let candidates = self.search_layer(&vector, curr_ep, self.config.ef_construction, l);
            let max_conn = if l == 0 { self.config.m0 } else { self.config.m };
            let cand_vec: Vec<DistNode> = candidates.iter().copied().collect();
            let neighbors = self.select_neighbors_heuristic(&cand_vec, max_conn);

            // 璁剧疆褰撳墠鑺傜偣鐨勯偦灞?            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.neighbors[l] = neighbors.clone();
            }

            // 鍙屽悜閾炬帴
            for &nb in &neighbors {
                // 鍏堟鏌ュ眰绾у吋瀹?                {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    if l > nb_node.level { continue; }
                }

                // 1. 鍏堟妸 nid 鍔犲叆閭诲眳鍒楄〃
                if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                    if l <= nb_node.level {
                        nb_node.neighbors[l].push(nid);
                    }
                }

                // 2. 濡傛灉瓒呰繃 max_conn锛岃鍓埌 max_conn 涓渶杩戦偦
                let neighbor_count = self.nodes.get(nb as usize).and_then(|opt| opt.as_ref())
                    .map(|n| n.neighbors[l].len()).unwrap_or(0);
                if neighbor_count > max_conn {
                    let nb_vec = self.nodes[nb as usize].as_ref().unwrap().vector.clone();
                    let nb_neighbors = self.nodes[nb as usize].as_ref().unwrap().neighbors[l].clone();
                    let dists: Vec<DistNode> = nb_neighbors.iter()
                        .map(|&x| DistNode {
                            dist: distance(&nb_vec, self.get_vector(x).unwrap_or(&[]), self.config.metric),
                            node_id: x,
                        })
                        .collect();
                    let pruned = self.select_neighbors_heuristic(&dists, max_conn);
                    if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                        nb_node.neighbors[l] = pruned;
                    }
                }
            }

            // 涓嬩竴灞傚叆鍙?            if let Some(closest) = self.closest_from_heap(&candidates) {
                curr_ep = closest;
            }
        }

        if level > self.max_level {
            self.entry_point = Some(nid);
            self.max_level = level;
        }
    }

    /// 鏌ヨ top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        let candidates = self.search_layer(query, curr_ep, self.config.ef_search.max(k), 0);
        let mut result: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 鍒犻櫎鍚戦噺
    pub fn remove(&mut self, id: VectorId) -> bool {
        let nid = match self.id_map.remove(&id) {
            Some(n) => n,
            None => return false,
        };

        if let Some(node_opt) = self.nodes.get_mut(nid as usize) {
            if let Some(node) = node_opt.take() {
                for l in 0..=node.level {
                    for &nb in &node.neighbors[l] {
                        if let Some(Some(ref mut nb_node)) = self.nodes.get_mut(nb as usize) {
                            if l <= nb_node.level {
                                nb_node.neighbors[l].retain(|&x| x != nid);
                            }
                        }
                    }
                }
            }
        }

        if self.entry_point == Some(nid) {
            self.entry_point = self.find_any_alive(nid);
        }
        self.free_list.push(nid);
        true
    }

    pub fn len(&self) -> usize { self.id_map.len() }
    pub fn is_empty(&self) -> bool { self.id_map.is_empty() }

    // ------------------------------------------------------------------
    // 鍐呴儴鏂规硶
    // ------------------------------------------------------------------

    fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes.get(nid as usize)?.as_ref().map(|n| n.vector.as_slice())
    }

    /// 鍦ㄦ煇灞傝椽蹇冩悳绱㈡渶杩戦偦
    fn greedy_closest(&self, query: &[f32], entry: NodeId, layer: usize) -> Option<NodeId> {
        let mut best = entry;
        let mut best_dist = distance(query, self.get_vector(entry)?, self.config.metric);
        let mut changed = true;
        while changed {
            changed = false;
            let node = self.nodes.get(best as usize)?.as_ref()?;
            if layer > node.level { return None; }
            for &nb in &node.neighbors[layer] {
                if let Some(v) = self.get_vector(nb) {
                    let d = distance(query, v, self.config.metric);
                    if d < best_dist {
                        best_dist = d;
                        best = nb;
                        changed = true;
                    }
                }
            }
        }
        Some(best)
    }

    /// 鍦ㄦ寚瀹氬眰鎼滅储 ef 涓渶杩戦偦锛堟爣鍑?HNSW beam search锛?    fn search_layer(&self, query: &[f32], entry: NodeId, ef: usize, layer: usize) -> BinaryHeap<DistNode> {
        let mut visited = HashSet::new();
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        // candidates: 鏈€灏忓爢锛岃窛绂绘渶杩戠殑鍊欓€夊厛鍑?        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        // result: 鏈€澶у爢锛岃窛绂绘渶杩滅殑鍦ㄥ爢椤讹紙鐢ㄤ簬娣樻卑锛?        let mut result = BinaryHeap::<DistNode>::new();

        visited.insert(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        while let Some(cand) = candidates.pop() {
            // 鍙?result 涓窛绂绘渶杩滅殑
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

            // 濡傛灉褰撳墠鍊欓€夎窛绂?> result 涓渶杩滆窛绂伙紝涓?result 宸叉弧锛屽仠姝?            if cand.dist > furthest_dist && result.len() >= ef {
                break;
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if layer <= n.level => n.neighbors.get(layer).cloned().unwrap_or_default(),
                _ => continue,
            };

            for nb in neighbors {
                if !visited.insert(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = distance(query, v, self.config.metric);

                let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

                if result.len() < ef || dist < furthest_dist {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                    // 濡傛灉 result 瓒呰繃 ef锛屾窐姹版渶杩滅殑
                    if result.len() > ef {
                        result.pop();
                    }
                }
            }
        }
        result
    }

    /// Heuristic neighbor selection (HNSW Algorithm 4)
    /// Selects diverse neighbors: keeps candidate if closer to query than to any already-selected neighbor
    fn select_neighbors_heuristic(&self, candidates: &[DistNode], max_conn: usize) -> Vec<NodeId> {
        if candidates.is_empty() {
            return vec![];
        }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal));
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        for cand in &sorted {
            if selected.len() >= max_conn {
                break;
            }

            // Check if candidate is closer to query than to any selected neighbor
            let cand_vec = match self.get_vector(cand.node_id) {
                Some(v) => v,
                None => continue,
            };

            let mut good = true;
            for sel in &selected {
                let sel_vec = match self.get_vector(sel.node_id) {
                    Some(v) => v,
                    None => continue,
                };
                let d = distance(&cand_vec, sel_vec, self.config.metric);
                if d < cand.dist {
                    good = false;
                    break;
                }
            }

            if good {
                selected.push(*cand);
            }
        }

        // If heuristic selected too few, fill with closest remaining
        if selected.len() < max_conn.min(sorted.len()) {
            let selected_ids: HashSet<NodeId> = selected.iter().map(|d| d.node_id).collect();
            for cand in &sorted {
                if selected.len() >= max_conn {
                    break;
                }
                if !selected_ids.contains(&cand.node_id) {
                    selected.push(*cand);
                }
            }
        }

        selected.iter().map(|d| d.node_id).collect()
    }

    fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter().min_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal)).map(|dn| dn.node_id)
    }

    fn random_level(&self) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x123456789ABCDEF0u64);
        let s = SEED.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed);
        let mut x = s;
        x ^= x >> 17; x = x.wrapping_mul(0x2545F4914F6CDD1D); x ^= x >> 31;
        let f = (x >> 11) as f64 / (1u64 << 53) as f64;
        let mut level = 0;
        let mut prob = f;
        while prob < self.config.level_mult && level < 16 {
            level += 1;
            prob = ((prob * 123456789.0) % 1.0).abs();
        }
        level
    }

    fn alloc_node_id(&mut self) -> NodeId {
        self.free_list.pop().unwrap_or_else(|| self.nodes.len() as NodeId)
    }

    fn find_any_alive(&self, excluded: NodeId) -> Option<NodeId> {
        for (i, opt) in self.nodes.iter().enumerate() {
            if i as NodeId != excluded && opt.is_some() && self.id_map.contains_key(&opt.as_ref().unwrap().id) {
                return Some(i as NodeId);
            }
        }
        None
    }
}

// ========================================================================
// 绠€鍗?RNG (XorShift64)
// ========================================================================

#[allow(dead_code)]
struct SimpleRng { state: u64 }

#[allow(dead_code)]
impl SimpleRng {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static C: AtomicU64 = AtomicU64::new(1);
        Self { state: C.fetch_add(1, Ordering::Relaxed) | 1 }
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        self.state = x; x
    }
    fn next_f64(&mut self) -> f64 { (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 }
}

// ========================================================================
// VectorStore 鈥?楂樺眰鍚戦噺瀛樺偍绠＄悊鍣?// ========================================================================

/// 鍚戦噺鎼滅储缁撴灉
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 鍚戦噺瀛樺偍绠＄悊鍣?pub struct VectorStore {
    index: HnswIndex,
    metadata: HashMap<VectorId, String>,
}

impl VectorStore {
    pub fn new(dim: usize) -> Self {
        Self { index: HnswIndex::new(HnswConfig { dim, ..Default::default() }), metadata: HashMap::new() }
    }

    pub fn with_config(config: HnswConfig) -> Self {
        Self { index: HnswIndex::new(config), metadata: HashMap::new() }
    }

    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, meta: Option<String>) {
        if let Some(m) = meta { self.metadata.insert(id, m); }
        self.index.insert(id, vector);
    }

    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.index.search(query, k).into_iter().map(|(id, score)| SearchResult { id, score }).collect()
    }

    /// GPU/CPU 鎵归噺鏆村姏鎼滅储 鈥?涓€涓?query 瀵规墍鏈夊悜閲忚绠楄窛绂?    /// 閫傚悎锛氬皬鏁版嵁闆嗗叏鎵€丠NSW 鏋勫缓鏃剁殑鍊欓€夎窛绂昏绠?    /// GPU 妯″紡锛?0K+ 鍚戦噺鏃惰嚜鍔ㄥ惎鐢紝PCIe 寮€閿€琚憡钖?    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let dim = self.index.config.dim;
        // 鏀堕泦鎵€鏈夊悜閲忓埌杩炵画 buffer
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in self.index.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() { return vec![]; }

        // GPU/CPU 鎵归噺璺濈璁＄畻
        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);

        // 鍙?top-K
        let mut pairs: Vec<(usize, f32)> = distances.into_iter().enumerate().collect();
        pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        pairs.truncate(k);
        pairs.into_iter().map(|(i, dist)| SearchResult { id: all_ids[i], score: dist }).collect()
    }

    pub fn remove(&mut self, id: VectorId) -> bool { self.metadata.remove(&id); self.index.remove(id) }
    pub fn len(&self) -> usize { self.index.len() }
    pub fn is_empty(&self) -> bool { self.index.is_empty() }
    pub fn get_metadata(&self, id: VectorId) -> Option<&str> { self.metadata.get(&id).map(|s| s.as_str()) }
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_index(dim: usize) -> HnswIndex {
        HnswIndex::new(HnswConfig {
            dim, m: 4, m0: 8, ef_construction: 20, ef_search: 20,
            level_mult: 1.0 / (4.0f64).ln(), ..Default::default()
        })
    }

    #[test]
    fn test_distance_cosine() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        let d = distance(&a, &b, DistanceMetric::Cosine);
        assert!((d - 1.0).abs() < 0.001, "cosine dist of orthogonal = ~1.0, got {d}");
        let d2 = distance(&a, &a, DistanceMetric::Cosine);
        assert!(d2.abs() < 0.001, "cosine dist of identical = ~0.0, got {d2}");
    }

    #[test]
    fn test_distance_l2() {
        let d = distance(&[0.0, 0.0], &[3.0, 4.0], DistanceMetric::L2);
        assert!((d - 5.0).abs() < 0.001, "L2 = 5.0, got {d}");
    }

    #[test]
    fn test_normalize() {
        let mut v = vec![3.0, 4.0];
        normalize(&mut v);
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_hnsw_insert_and_search() {
        let mut idx = make_test_index(3);
        idx.insert(1, vec![1.0, 0.0, 0.0]);
        idx.insert(2, vec![0.0, 1.0, 0.0]);
        idx.insert(3, vec![0.0, 0.0, 1.0]);
        idx.insert(4, vec![1.0, 1.0, 0.0]);
        idx.insert(5, vec![0.0, 1.0, 1.0]);
        assert_eq!(idx.len(), 5);
        let r = idx.search(&[1.0, 0.0, 0.0], 2);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 1);
    }

    #[test]
    fn test_hnsw_large_dataset() {
        let mut idx = make_test_index(4);
        let mut rng = SimpleRng::new();
        for i in 0..200u64 {
            let v: Vec<f32> = (0..4).map(|_| rng.next_f64() as f32).collect();
            idx.insert(i, v);
        }
        assert_eq!(idx.len(), 200);
        let r = idx.search(&[0.5, 0.5, 0.5, 0.5], 10);
        assert_eq!(r.len(), 10);
    }

    #[test]
    fn test_hnsw_remove() {
        let mut idx = make_test_index(2);
        idx.insert(1, vec![1.0, 0.0]);
        idx.insert(2, vec![0.0, 1.0]);
        idx.insert(3, vec![1.0, 1.0]);
        assert!(idx.remove(2));
        assert!(!idx.remove(999));
        assert_eq!(idx.len(), 2);
        let r = idx.search(&[1.0, 0.0], 2);
        assert!(r.iter().all(|(id, _)| *id != 2));
    }

    #[test]
    fn test_hnsw_empty_search() {
        let idx = make_test_index(3);
        assert!(idx.search(&[1.0, 0.0, 0.0], 5).is_empty());
    }

    #[test]
    fn test_vector_store() {
        let mut s = VectorStore::new(3);
        s.insert(1, vec![1.0, 0.0, 0.0], Some("doc A".into()));
        s.insert(2, vec![0.0, 1.0, 0.0], Some("doc B".into()));
        s.insert(3, vec![0.5, 0.5, 0.0], None);
        assert_eq!(s.len(), 3);
        assert_eq!(s.get_metadata(1), Some("doc A"));
        let r = s.search(&[0.5, 0.5, 0.0], 2);
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn test_recall_accuracy() {
        let mut idx = make_test_index(3);
        idx.insert(1, vec![1.0, 0.0, 0.0]);
        idx.insert(2, vec![0.9, 0.1, 0.0]);
        idx.insert(3, vec![0.0, 1.0, 0.0]);
        idx.insert(4, vec![0.0, 0.0, 1.0]);
        let r = idx.search(&[1.0, 0.0, 0.0], 2);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 1);
    }

    #[test]
    fn test_l2_metric() {
        let mut idx = HnswIndex::new(HnswConfig {
            dim: 2, m: 4, m0: 8, ef_construction: 20, ef_search: 20,
            level_mult: 1.0 / (4.0f64).ln(), metric: DistanceMetric::L2,
        });
        idx.insert(1, vec![0.0, 0.0]);
        idx.insert(2, vec![1.0, 0.0]);
        idx.insert(3, vec![0.0, 1.0]);
        idx.insert(4, vec![10.0, 10.0]);
        let r = idx.search(&[0.1, 0.1], 2);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 1);
    }

    // ====================================================================
    // v0.5.1 娣峰悎鏌ヨ鍩哄噯娴嬭瘯 + 鍙洖鐜囪瘎浼?    // ====================================================================

    /// 鐢熸垚闅忔満鍚戦噺锛堝彲鎸囧畾绉嶅瓙鍋忕Щ浠ュ尯鍒嗙皣锛?    fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
        let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
        normalize(&mut v);
        v
    }

    /// 鏆村姏绮剧‘ top-K锛堢敤浜庡彫鍥炵巼璁＄畻锛?    fn brute_force_top_k(
        query: &[f32],
        vectors: &[(u64, Vec<f32>)],
        k: usize,
        metric: DistanceMetric,
    ) -> Vec<(u64, f32)> {
        let mut scored: Vec<(u64, f32)> = vectors.iter()
            .map(|(id, v)| (*id, distance(query, v, metric)))
            .collect();
        scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        scored.truncate(k);
        scored
    }

    /// 璁＄畻 HNSW 鍦ㄧ粰瀹氭暟鎹泦涓婄殑鍙洖鐜?    fn compute_recall(
        index: &HnswIndex,
        queries: &[Vec<f32>],
        ground_truth: &[Vec<u64>],
        k: usize,
    ) -> f32 {
        let mut total_hits = 0usize;
        let mut total_possible = 0usize;
        for (qi, query) in queries.iter().enumerate() {
            let results: std::collections::HashSet<u64> = index.search(query, k)
                .iter().map(|(id, _)| *id).collect();
            let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
            total_hits += results.intersection(&gt).count();
            total_possible += k;
        }
        if total_possible == 0 { return 0.0; }
        total_hits as f32 / total_possible as f32
    }

    #[test]
    fn test_bench_10k_insert_and_search() {
        let dim = 64;
        let n = 10_000;
        let k = 10;
        let num_queries = 50;

        let config = HnswConfig {
            dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
        };
        let mut index = HnswIndex::new(config);

        // 鎻掑叆 10K 鍚戦噺
        let mut rng = SimpleRng::new();
        let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = random_vector(dim, &mut rng);
            all_vectors.push((i, v.clone()));
            index.insert(i, v);
        }
        let insert_time = start.elapsed();
        let insert_per_sec = n as f64 / insert_time.as_secs_f64();

        // 鐢熸垚鏌ヨ + ground truth
        let mut queries = Vec::with_capacity(num_queries);
        let mut ground_truth = Vec::with_capacity(num_queries);
        for _ in 0..num_queries {
            let q = random_vector(dim, &mut rng);
            let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
                .iter().map(|(id, _)| *id).collect();
            queries.push(q);
            ground_truth.push(gt);
        }

        // 鎼滅储寤惰繜
        let start = std::time::Instant::now();
        for query in &queries {
            let _ = index.search(query, k);
        }
        let search_time = start.elapsed();
        let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;

        // 鍙洖鐜?        let recall = compute_recall(&index, &queries, &ground_truth, k);

        eprintln!("\n=== HNSW Benchmark: 10K vectors, dim={} ===", dim);
        eprintln!("Insert: {} vec/s ({:.1?} total)", insert_per_sec as u64, insert_time);
        eprintln!("Search: avg {:.1} 碌s/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 鏂█锛氭悳绱㈠欢杩?< 1ms锛屽彫鍥炵巼 > 80%
        assert!(avg_search_us < 1000.0, "search latency {avg_search_us:.1} 碌s exceeds 1ms");
        assert!(recall > 0.80, "recall@{k} = {:.1}% < 80%", recall * 100.0);
    }

    #[test]
    fn test_bench_50k_insert_and_search() {
        let dim = 64;
        let n = 50_000;
        let k = 10;
        let num_queries = 50;

        let config = HnswConfig {
            dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
        };
        let mut index = HnswIndex::new(config);

        let mut rng = SimpleRng::new();
        let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = random_vector(dim, &mut rng);
            all_vectors.push((i, v.clone()));
            index.insert(i, v);
        }
        let insert_time = start.elapsed();

        let mut queries = Vec::with_capacity(num_queries);
        let mut ground_truth = Vec::with_capacity(num_queries);
        for _ in 0..num_queries {
            let q = random_vector(dim, &mut rng);
            let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
                .iter().map(|(id, _)| *id).collect();
            queries.push(q);
            ground_truth.push(gt);
        }

        let start = std::time::Instant::now();
        for query in &queries {
            let _ = index.search(query, k);
        }
        let search_time = start.elapsed();
        let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
        let recall = compute_recall(&index, &queries, &ground_truth, k);

        eprintln!("\n=== HNSW Benchmark: 50K vectors, dim={} ===", dim);
        eprintln!("Insert: {:.0} vec/s ({:.1?} total)", n as f64 / insert_time.as_secs_f64(), insert_time);
        eprintln!("Search: avg {:.1} 碌s/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 50K 鏁版嵁涓嬶紝鎼滅储 < 2ms锛屽彫鍥炵巼 > 75%
        assert!(avg_search_us < 2000.0, "search latency {avg_search_us:.1} 碌s exceeds 2ms");
        assert!(recall > 0.75, "recall@{k} = {:.1}% < 75%", recall * 100.0);
    }

    #[test]
    fn test_bench_100k_insert_and_search() {
        let dim = 64;
        let n = 100_000;
        let k = 10;
        let num_queries = 30;

        let config = HnswConfig {
            dim, m: 16, m0: 32, ef_construction: 128, ef_search: 128,
            level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
        };
        let mut index = HnswIndex::new(config);

        let mut rng = SimpleRng::new();
        let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = random_vector(dim, &mut rng);
            all_vectors.push((i, v.clone()));
            index.insert(i, v);
        }
        let insert_time = start.elapsed();

        let mut queries = Vec::with_capacity(num_queries);
        let mut ground_truth = Vec::with_capacity(num_queries);
        for _ in 0..num_queries {
            let q = random_vector(dim, &mut rng);
            let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
                .iter().map(|(id, _)| *id).collect();
            queries.push(q);
            ground_truth.push(gt);
        }

        let start = std::time::Instant::now();
        for query in &queries {
            let _ = index.search(query, k);
        }
        let search_time = start.elapsed();
        let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
        let recall = compute_recall(&index, &queries, &ground_truth, k);

        eprintln!("\n=== HNSW Benchmark: 100K vectors, dim={} ===", dim);
        eprintln!("Insert: {:.0} vec/s ({:.1?} total)", n as f64 / insert_time.as_secs_f64(), insert_time);
        eprintln!("Search: avg {:.1} 碌s/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 100K 涓嬶紝鎼滅储 < 5ms锛屽彫鍥炵巼 > 70%
        assert!(avg_search_us < 5000.0, "search latency {avg_search_us:.1} 碌s exceeds 5ms");
        assert!(recall > 0.70, "recall@{k} = {:.1}% < 70%", recall * 100.0);
    }

    /// 娣峰悎鏌ヨ鍩哄噯锛氬厛缁撴瀯鍖栬繃婊わ紙妯℃嫙锛夛紝鍐?VectorSearch
    #[test]
    fn test_bench_hybrid_query() {
        let dim = 64;
        let n = 50_000;
        let k = 5;

        let config = HnswConfig {
            dim, m: 16, m0: 32, ef_construction: 100, ef_search: 50,
            level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
        };
        let mut store = VectorStore::with_config(config);

        let mut rng = SimpleRng::new();

        // 鎻掑叆 50K 鍚戦噺锛屽甫鏍囩鍏冩暟鎹?        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = random_vector(dim, &mut rng);
            // 妯℃嫙鏍囩锛氬墠 50% 鏄?"active"锛屽悗 50% 鏄?"inactive"
            let tag = if i < n as u64 / 2 { "active" } else { "inactive" };
            let category = format!("cat_{}", i % 10);
            let meta = format!("{{\"tag\":\"{}\",\"category\":\"{}\"}}", tag, category);
            store.insert(i, v, Some(meta));
        }
        let insert_time = start.elapsed();

        // 娣峰悎鏌ヨ锛歏ectorSearch + 鍚庤繃婊わ紙妯℃嫙缁撴瀯鍖栬繃婊わ級
        let query = random_vector(dim, &mut rng);
        let num_queries = 50;

        let start = std::time::Instant::now();
        let mut filtered_results_count = 0;
        for _ in 0..num_queries {
            // 1. 鍚戦噺鎼滅储鍙?top-50锛堣繃閲囨牱浠ヨˉ鍋胯繃婊ゆ崯澶憋級
            let results = store.search(&query, 50);
            // 2. 缁撴瀯鍖栧悗杩囨护锛氬彧淇濈暀 tag=active
            let filtered: Vec<&SearchResult> = results.iter()
                .filter(|r| {
                    if let Some(meta) = store.get_metadata(r.id) {
                        meta.contains("\"tag\":\"active\"")
                    } else {
                        false
                    }
                })
                .take(k)
                .collect();
            filtered_results_count += filtered.len();
        }
        let hybrid_time = start.elapsed();
        let avg_hybrid_us = hybrid_time.as_micros() as f64 / num_queries as f64;

        eprintln!("\n=== Hybrid Query Benchmark: 50K, dim={} ===", dim);
        eprintln!("Insert: {:.0} vec/s ({:.1?})", n as f64 / insert_time.as_secs_f64(), insert_time);
        eprintln!("Hybrid (VectorSearch + filter): avg {:.1} 碌s/query", avg_hybrid_us);
        eprintln!("Avg filtered results: {:.1}/query", filtered_results_count as f64 / num_queries as f64);

        // 娣峰悎鏌ヨ < 1ms
        assert!(avg_hybrid_us < 1000.0, "hybrid query {avg_hybrid_us:.1} 碌s exceeds 1ms");
    }

    /// L2 璺濈涓嬬殑鍩哄噯
    #[test]
    fn test_bench_l2_10k() {
        let dim = 32;
        let n = 10_000;
        let k = 10;
        let num_queries = 30;

        let config = HnswConfig {
            dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::L2,
        };
        let mut index = HnswIndex::new(config);

        let mut rng = SimpleRng::new();
        let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
        for i in 0..n as u64 {
            let v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
            all_vectors.push((i, v.clone()));
            index.insert(i, v);
        }

        let mut queries = Vec::with_capacity(num_queries);
        let mut ground_truth = Vec::with_capacity(num_queries);
        for _ in 0..num_queries {
            let q: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
            let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::L2)
                .iter().map(|(id, _)| *id).collect();
            queries.push(q);
            ground_truth.push(gt);
        }

        let start = std::time::Instant::now();
        for query in &queries {
            let _ = index.search(query, k);
        }
        let search_time = start.elapsed();
        let avg_us = search_time.as_micros() as f64 / num_queries as f64;
        let recall = compute_recall(&index, &queries, &ground_truth, k);

        eprintln!("\n=== HNSW L2 Benchmark: 10K, dim={} ===", dim);
        eprintln!("Search: avg {:.1} 碌s/query, Recall@{}: {:.1}%", avg_us, k, recall * 100.0);
        assert!(avg_us < 1000.0);
        assert!(recall > 0.80);
    }
}
