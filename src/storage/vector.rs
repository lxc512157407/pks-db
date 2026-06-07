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
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
}

/// 计算两个向量之间的距离
pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    match metric {
        DistanceMetric::Cosine => {
            let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
            let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
            let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
            if norm_a == 0.0 || norm_b == 0.0 { return 1.0; }
            1.0 - dot / (norm_a * norm_b)
        }
        DistanceMetric::L2 => {
            a.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()
        }
    }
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

/// 最大堆节点（距离最大在顶），用于保留 top-K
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
        o.dist.partial_cmp(&self.dist).unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}

/// 最小堆节点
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
        self.dist.partial_cmp(&o.dist).unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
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
            ef_construction: 100, ef_search: 50,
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
            let neighbors = self.select_neighbors(&candidates, max_conn);

            // 设置当前节点的邻居
            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.neighbors[l] = neighbors.clone();
            }

            // 双向链接
            for &nb in &neighbors {
                // 先收集需要的信息
                let needs_prune = {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    if l > nb_node.level { continue; }
                    nb_node.neighbors[l].len() >= max_conn
                };

                if needs_prune {
                    // 需要裁剪：先收集所有距离
                    let nb_vec = self.nodes[nb as usize].as_ref().unwrap().vector.clone();
                    let nb_neighbors = self.nodes[nb as usize].as_ref().unwrap().neighbors[l].clone();
                    let dists: Vec<DistNode> = nb_neighbors.iter()
                        .map(|&x| DistNode {
                            dist: distance(&nb_vec, self.get_vector(x).unwrap_or(&[]), self.config.metric),
                            node_id: x,
                        })
                        .collect();
                    let pruned = self.select_neighbors_vec(&dists, max_conn);
                    if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                        nb_node.neighbors[l] = pruned;
                    }
                } else {
                    if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                        if l <= nb_node.level {
                            nb_node.neighbors[l].push(nid);
                        }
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

    /// 在指定层搜索 ef 个最近邻（beam search）
    fn search_layer(&self, query: &[f32], entry: NodeId, ef: usize, layer: usize) -> BinaryHeap<DistNode> {
        let mut visited = HashSet::new();
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.insert(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        while let Some(cand) = candidates.pop() {
            if let Some(top) = result.peek() {
                if cand.dist > top.dist && result.len() >= ef { break; }
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if layer <= n.level => n.neighbors.get(layer).cloned().unwrap_or_default(),
                _ => continue,
            };

            for nb in neighbors {
                if !visited.insert(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = distance(query, v, self.config.metric);

                if result.len() < ef {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                } else if let Some(top) = result.peek() {
                    if dist < top.dist {
                        candidates.push(DistNodeMin { dist, node_id: nb });
                        result.pop();
                        result.push(DistNode { dist, node_id: nb });
                    }
                }
            }
        }
        result
    }

    fn select_neighbors(&self, heap: &BinaryHeap<DistNode>, max_conn: usize) -> Vec<NodeId> {
        let mut v: Vec<DistNode> = heap.iter().copied().collect();
        v.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal));
        v.iter().take(max_conn).map(|dn| dn.node_id).collect()
    }

    fn select_neighbors_vec(&self, dists: &[DistNode], max_conn: usize) -> Vec<NodeId> {
        let mut v = dists.to_vec();
        v.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal));
        v.iter().take(max_conn).map(|dn| dn.node_id).collect()
    }

    fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter().min_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal)).map(|dn| dn.node_id)
    }

    fn random_level(&self) -> usize {
        let mut rng = SimpleRng::new();
        let mut level = 0;
        while rng.next_f64() < self.config.level_mult && level < 16 { level += 1; }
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

struct SimpleRng { state: u64 }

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
}
