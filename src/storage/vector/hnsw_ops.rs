//! HNSW 内部操作方法（拆分自 hnsw.rs）
//!
//! 包含：贪心搜索、层搜索、邻居链接、邻居选择等核心算法实现

use std::collections::{BinaryHeap, HashSet};

use super::distance::{distance, DistNode, DistNodeMin};
use super::hnsw::{HnswIndex, NodeId};

impl HnswIndex {
    /// 在某层贪心搜索最近邻
    pub(crate) fn greedy_closest(&self, query: &[f32], entry: NodeId, layer: usize) -> Option<NodeId> {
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
    pub(crate) fn search_layer(&self, query: &[f32], entry: NodeId, ef: usize, layer: usize) -> BinaryHeap<DistNode> {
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
    pub(crate) fn link_neighbors(&mut self, nid: NodeId, neighbors: &[NodeId], l: usize, max_conn: usize) {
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
    pub(crate) fn select_neighbors_heuristic(&self, candidates: &[DistNode], max_conn: usize) -> Vec<NodeId> {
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

    pub(crate) fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter().min_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal)).map(|dn| dn.node_id)
    }

    pub(crate) fn random_level(&self) -> usize {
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

    pub(crate) fn alloc_node_id(&mut self) -> NodeId {
        self.free_list.pop().unwrap_or_else(|| self.nodes.len() as NodeId)
    }

    pub(crate) fn find_any_alive(&self, excluded: NodeId) -> Option<NodeId> {
        for (i, opt) in self.nodes.iter().enumerate() {
            if i as NodeId != excluded && opt.is_some() && self.id_map.contains_key(&opt.as_ref().unwrap().id) {
                return Some(i as NodeId);
            }
        }
        None
    }

    fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes.get(nid as usize)?.as_ref().map(|n| n.vector.as_slice())
    }
}
