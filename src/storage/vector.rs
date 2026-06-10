/// HNSW (Hierarchical Navigable Small World) 向量索引
///
/// 用于 AI Agent 的语义搜索和相似度检索。纯 Rust 自研实现。
///
/// 核心算法：
/// - 多层图结构，上层稀疏下层密集
/// - 插入时从顶层逐层向下找最近邻，每层贪心搜索
/// - 查询时同理，从入口点逐层下降，底层做 beam search
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Ordering;

// ========================================================================
// 距离度量
// ========================================================================

/// 距离度量类型
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
}

/// 计算两个向量之间的距离（SIMD 优化）
pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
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

/// 归一化向量到单位长度
pub fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vec.iter_mut() { *v /= norm; }
    }
}

// ========================================================================
// 优先队列辅助类型
// ========================================================================

/// 最大堆节点（距离最大在顶），用于 result 集合，保留最近的 ef 个
#[derive(Debug, Clone, Copy)]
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
        // 正序：大距离 → 大 Ord → 堆顶。pop 返回最远距离。
        self.dist.partial_cmp(&o.dist).unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
    }
}

/// 最小堆节点（距离最小在顶），用于候选集合，优先探索最近邻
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
        // 反序：小距离 → 大 Ord → 堆顶。pop 返回最近距离。
        o.dist.partial_cmp(&self.dist).unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}

// ========================================================================
// HNSW 索引
// ========================================================================

/// 外部向量 ID
pub type VectorId = u64;
/// 内部节点 ID
type NodeId = u32;

/// HNSW 图中的一个节点
#[derive(Debug, Clone)]
struct HnswNode {
    id: VectorId,
    vector: Vec<f32>,
    /// 每层邻居: neighbors[layer] = Vec<NodeId>
    neighbors: Vec<Vec<NodeId>>,
    level: usize,
}

/// HNSW 配置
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

/// HNSW 向量索引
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

    /// 插入向量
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

        // 从顶层向下搜索最近邻入口
        let mut curr_ep = ep;
        for l in ((level + 1)..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(&vector, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 从 min(level, max_level) 到 0 层插入连接
        for l in (0..=level.min(self.max_level)).rev() {
            let candidates = self.search_layer(&vector, curr_ep, self.config.ef_construction, l);
            let max_conn = if l == 0 { self.config.m0 } else { self.config.m };
            let cand_vec: Vec<DistNode> = candidates.iter().copied().collect();
            let neighbors = self.select_neighbors_heuristic(&cand_vec, max_conn);

            // 设置当前节点的邻居
            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.neighbors[l] = neighbors.clone();
            }

            // 双向链接
            for &nb in &neighbors {
                // 先检查层级兼容
                {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    if l > nb_node.level { continue; }
                }

                // 1. 先把 nid 加入邻居列表
                if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                    if l <= nb_node.level {
                        nb_node.neighbors[l].push(nid);
                    }
                }

                // 2. 如果超过 max_conn，裁剪到 max_conn 个最近邻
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

            // 下一层入口
            if let Some(closest) = self.closest_from_heap(&candidates) {
                curr_ep = closest;
            }
        }

        if level > self.max_level {
            self.entry_point = Some(nid);
            self.max_level = level;
        }
    }

    /// 查询 top-K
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

    /// 删除向量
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
    // 内部方法
    // ------------------------------------------------------------------

    fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes.get(nid as usize)?.as_ref().map(|n| n.vector.as_slice())
    }

    /// 在某层贪心搜索最近邻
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

    /// 在指定层搜索 ef 个最近邻（标准 HNSW beam search）
    fn search_layer(&self, query: &[f32], entry: NodeId, ef: usize, layer: usize) -> BinaryHeap<DistNode> {
        let mut visited = HashSet::new();
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        // candidates: 最小堆，距离最近的候选先出
        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        // result: 最大堆，距离最远的在堆顶（用于淘汰）
        let mut result = BinaryHeap::<DistNode>::new();

        visited.insert(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        while let Some(cand) = candidates.pop() {
            // 取 result 中距离最远的
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

            // 如果当前候选距离 > result 中最远距离，且 result 已满，停止
            if cand.dist > furthest_dist && result.len() >= ef {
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
                    // 如果 result 超过 ef，淘汰最远的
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
// 简单 RNG (XorShift64)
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
// VectorStore — 高层向量存储管理器
// ========================================================================

/// 向量搜索结果
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 向量存储管理器
pub struct VectorStore {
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

    /// GPU/CPU 批量暴力搜索 — 一个 query 对所有向量计算距离
    /// 适合：小数据集全扫、HNSW 构建时的候选距离计算
    /// GPU 模式：10K+ 向量时自动启用，PCIe 开销被摊薄
    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let dim = self.index.config.dim;
        // 收集所有向量到连续 buffer
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in self.index.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() { return vec![]; }

        // GPU/CPU 批量距离计算
        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);

        // 取 top-K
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
// 测试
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
    // v0.5.1 混合查询基准测试 + 召回率评估
    // ====================================================================

    /// 生成随机向量（可指定种子偏移以区分簇）
    fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
        let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
        normalize(&mut v);
        v
    }

    /// 暴力精确 top-K（用于召回率计算）
    fn brute_force_top_k(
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

    /// 计算 HNSW 在给定数据集上的召回率
    fn compute_recall(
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

        // 插入 10K 向量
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

        // 生成查询 + ground truth
        let mut queries = Vec::with_capacity(num_queries);
        let mut ground_truth = Vec::with_capacity(num_queries);
        for _ in 0..num_queries {
            let q = random_vector(dim, &mut rng);
            let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
                .iter().map(|(id, _)| *id).collect();
            queries.push(q);
            ground_truth.push(gt);
        }

        // 搜索延迟
        let start = std::time::Instant::now();
        for query in &queries {
            let _ = index.search(query, k);
        }
        let search_time = start.elapsed();
        let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;

        // 召回率
        let recall = compute_recall(&index, &queries, &ground_truth, k);

        eprintln!("\n=== HNSW Benchmark: 10K vectors, dim={} ===", dim);
        eprintln!("Insert: {} vec/s ({:.1?} total)", insert_per_sec as u64, insert_time);
        eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 断言：搜索延迟 < 1ms，召回率 > 80%
        assert!(avg_search_us < 1000.0, "search latency {avg_search_us:.1} µs exceeds 1ms");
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
        eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 50K 数据下，搜索 < 2ms，召回率 > 75%
        assert!(avg_search_us < 2000.0, "search latency {avg_search_us:.1} µs exceeds 2ms");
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
        eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
        eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

        // 100K 下，搜索 < 5ms，召回率 > 70%
        assert!(avg_search_us < 5000.0, "search latency {avg_search_us:.1} µs exceeds 5ms");
        assert!(recall > 0.70, "recall@{k} = {:.1}% < 70%", recall * 100.0);
    }

    /// 混合查询基准：先结构化过滤（模拟），再 VectorSearch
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

        // 插入 50K 向量，带标签元数据
        let start = std::time::Instant::now();
        for i in 0..n as u64 {
            let v = random_vector(dim, &mut rng);
            // 模拟标签：前 50% 是 "active"，后 50% 是 "inactive"
            let tag = if i < n as u64 / 2 { "active" } else { "inactive" };
            let category = format!("cat_{}", i % 10);
            let meta = format!("{{\"tag\":\"{}\",\"category\":\"{}\"}}", tag, category);
            store.insert(i, v, Some(meta));
        }
        let insert_time = start.elapsed();

        // 混合查询：VectorSearch + 后过滤（模拟结构化过滤）
        let query = random_vector(dim, &mut rng);
        let num_queries = 50;

        let start = std::time::Instant::now();
        let mut filtered_results_count = 0;
        for _ in 0..num_queries {
            // 1. 向量搜索取 top-50（过采样以补偿过滤损失）
            let results = store.search(&query, 50);
            // 2. 结构化后过滤：只保留 tag=active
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
        eprintln!("Hybrid (VectorSearch + filter): avg {:.1} µs/query", avg_hybrid_us);
        eprintln!("Avg filtered results: {:.1}/query", filtered_results_count as f64 / num_queries as f64);

        // 混合查询 < 1ms
        assert!(avg_hybrid_us < 1000.0, "hybrid query {avg_hybrid_us:.1} µs exceeds 1ms");
    }

    /// L2 距离下的基准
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
        eprintln!("Search: avg {:.1} µs/query, Recall@{}: {:.1}%", avg_us, k, recall * 100.0);
        assert!(avg_us < 1000.0);
        assert!(recall > 0.80);
    }
}
