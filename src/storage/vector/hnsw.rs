/// HNSW (Hierarchical Navigable Small World) 向量索引核心
///
/// 用于 AI Agent 的语义搜索和相似度检索。纯 Rust 自研实现。
///
/// 核心算法（参考 Malkov & Yashunin, TPAMI 2018）：
/// - 多层图结构，上层稀疏下层密集
/// - 插入时从顶层逐层向下找最近邻，每层贪心搜索
/// - 查询时同理，从入口点逐层下降，底层做 beam search
/// - Heuristic neighbor selection（Algorithm 4）提升多样性
use std::collections::{BinaryHeap, HashMap, HashSet};

use super::distance::{distance, DistNode, DistNodeMin, DistanceMetric};

/// 外部向量 ID
pub type VectorId = u64;
/// 内部节点 ID
pub(crate) type NodeId = u32;

/// HNSW 图中的一个节点
#[derive(Debug, Clone)]
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,
    pub(crate) vector: Vec<f32>,
    /// 每层邻居: neighbors[layer] = Vec<NodeId>
    pub(crate) neighbors: Vec<Vec<NodeId>>,
    pub(crate) level: usize,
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
    pub(crate) nodes: Vec<Option<HnswNode>>,
    id_map: HashMap<VectorId, NodeId>,
    entry_point: Option<NodeId>,
    max_level: usize,
    pub(crate) config: HnswConfig,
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
            self.link_neighbors(nid, &neighbors, l, max_conn);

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
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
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

    /// 返回所有有效节点的 (VectorId, vector) 快照，用于持久化
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect()
    }

    /// 返回当前索引的配置副本
    pub fn config(&self) -> &HnswConfig {
        &self.config
    }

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

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.insert(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if cand.dist > furthest_dist && result.len() >= ef { break; }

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
                    if result.len() > ef { result.pop(); }
                }
            }
        }
        result
    }

    /// 双向链接 + 裁剪
    fn link_neighbors(&mut self, nid: NodeId, neighbors: &[NodeId], l: usize, max_conn: usize) {
        for &nb in neighbors {
            {
                let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                    Some(n) => n,
                    None => continue,
                };
                if l > nb_node.level { continue; }
            }

            if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                if l <= nb_node.level {
                    nb_node.neighbors[l].push(nid);
                }
            }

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
    }

    /// Heuristic neighbor selection (HNSW Algorithm 4)
    fn select_neighbors_heuristic(&self, candidates: &[DistNode], max_conn: usize) -> Vec<NodeId> {
        if candidates.is_empty() { return vec![]; }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal));
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        for cand in &sorted {
            if selected.len() >= max_conn { break; }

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
                if d < cand.dist { good = false; break; }
            }

            if good { selected.push(*cand); }
        }

        // If heuristic selected too few, fill with closest remaining
        if selected.len() < max_conn.min(sorted.len()) {
            let selected_ids: HashSet<NodeId> = selected.iter().map(|d| d.node_id).collect();
            for cand in &sorted {
                if selected.len() >= max_conn { break; }
                if !selected_ids.contains(&cand.node_id) { selected.push(*cand); }
            }
        }

        selected.iter().map(|d| d.node_id).collect()
    }

    fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter().min_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal)).map(|dn| dn.node_id)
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
