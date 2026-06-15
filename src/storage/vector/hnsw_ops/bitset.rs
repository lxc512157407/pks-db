//! HNSW BitSet 及基本操作
//!
//! 包含 BitSet 位图实现和 HNSW 索引的贪心搜索、层搜索、邻居链接等核心算法。

use std::collections::BinaryHeap;

use super::super::distance::{distance, DistNode, DistNodeMin};
use super::super::hnsw::{HnswIndex, NodeId};

// ────────────────── Bitset 替代 HashSet ──────────────────

/// 紧凑位图，用于 visited 集合，比 HashSet 快 5-10x
pub(crate) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    #[inline]
    pub(crate) fn with_capacity(nbits: usize) -> Self {
        Self {
            words: vec![0u64; nbits.div_ceil(64)],
        }
    }

    #[inline]
    pub(crate) fn set(&mut self, bit: u32) -> bool {
        let idx = bit as usize >> 6;
        let mask = 1u64 << (bit as u64 & 63);
        if idx >= self.words.len() {
            self.words.resize(idx + 1, 0);
        }
        let old = self.words[idx] & mask;
        self.words[idx] |= mask;
        old != 0
    }
}

// ────────────────── HNSW 核心操作 ──────────────────

impl HnswIndex {
    /// 在某层贪心搜索最近邻
    ///
    /// 当节点邻居已压缩（neighbors_compressed=true）时，从 compressed_neighbor_cache 解压邻居。
    pub(crate) fn greedy_closest(
        &self,
        query: &[f32],
        entry: NodeId,
        layer: usize,
    ) -> Option<NodeId> {
        let mut best = entry;
        let mut best_dist = distance(query, self.get_vector(entry)?, self.config.metric);
        let mut changed = true;
        while changed {
            changed = false;
            let node = self.nodes.get(best as usize)?.as_ref()?;
            if layer > node.level {
                return None;
            }

            // 获取邻居：已压缩则从缓存解压，否则走原始路径
            let decompressed;
            let neighbors: &[NodeId] = if node.neighbors_compressed {
                decompressed = self.decompress_neighbors(best, layer);
                decompressed.as_slice()
            } else {
                node.neighbors
                    .get(layer)
                    .map(|v| v.as_slice())
                    .unwrap_or(&[])
            };

            for &nb in neighbors {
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
    ///
    /// 当节点邻居已压缩（neighbors_compressed=true）时，从 compressed_neighbor_cache 解压邻居。
    pub(crate) fn search_layer(
        &self,
        query: &[f32],
        entry: NodeId,
        ef: usize,
        layer: usize,
    ) -> BinaryHeap<DistNode> {
        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin {
            dist: entry_dist,
            node_id: entry,
        });
        result.push(DistNode {
            dist: entry_dist,
            node_id: entry,
        });

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if cand.dist > furthest_dist && result.len() >= ef {
                break;
            }

            let node = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if layer <= n.level => n,
                _ => continue,
            };

            // 获取邻居：已压缩则从缓存解压，否则走原始路径
            let decompressed;
            let neighbors: &[NodeId] = if node.neighbors_compressed {
                decompressed = self.decompress_neighbors(cand.node_id, layer);
                decompressed.as_slice()
            } else {
                match node.neighbors.get(layer) {
                    Some(nbs) => nbs.as_slice(),
                    None => continue,
                }
            };

            for &nb in neighbors {
                if visited.set(nb) {
                    continue;
                }
                let v = match self.get_vector(nb) {
                    Some(v) => v,
                    None => continue,
                };
                let dist = distance(query, v, self.config.metric);
                let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

                if result.len() < ef || dist < furthest_dist {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                    if result.len() > ef {
                        result.pop();
                    }
                }
            }
        }
        result
    }

    /// 双向链接 + 裁剪
    pub(crate) fn link_neighbors(
        &mut self,
        nid: NodeId,
        neighbors: &[NodeId],
        l: usize,
        max_conn: usize,
    ) {
        for &nb in neighbors {
            {
                let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                    Some(n) => n,
                    None => continue,
                };
                if l > nb_node.level {
                    continue;
                }
                // 邻居已压缩时跳过（neighbors 为空，不支持写入操作）
                if nb_node.neighbors_compressed {
                    continue;
                }
            }

            if let Some(ref mut nb_node) =
                self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut())
            {
                if l <= nb_node.level {
                    nb_node.neighbors[l].push(nid);
                }
            }

            let neighbor_count = self
                .nodes
                .get(nb as usize)
                .and_then(|opt| opt.as_ref())
                .map(|n| n.neighbors[l].len())
                .unwrap_or(0);
            if neighbor_count > max_conn {
                let dists: Vec<DistNode> = {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    let nb_vec = &nb_node.vector;
                    nb_node.neighbors[l]
                        .iter()
                        .filter_map(|&x| {
                            let v = self.get_vector(x)?;
                            Some(DistNode {
                                dist: distance(nb_vec, v, self.config.metric),
                                node_id: x,
                            })
                        })
                        .collect()
                };
                let pruned = self.select_neighbors_heuristic(&dists, max_conn);
                if let Some(ref mut nb_node) =
                    self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut())
                {
                    nb_node.neighbors[l] = pruned;
                }
            }
        }
    }

    /// Heuristic neighbor selection (HNSW Algorithm 4)
    pub(crate) fn select_neighbors_heuristic(
        &self,
        candidates: &[DistNode],
        max_conn: usize,
    ) -> Vec<NodeId> {
        if candidates.is_empty() {
            return vec![];
        }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| {
            a.dist
                .partial_cmp(&b.dist)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

        let max_conn = max_conn.min(sorted.len());
        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        let candidate_vecs: Vec<(NodeId, &[f32])> = sorted
            .iter()
            .filter_map(|c| self.get_vector(c.node_id).map(|v| (c.node_id, v)))
            .collect();

        for &cand in sorted.iter() {
            if selected.len() >= max_conn {
                break;
            }

            let cand_vec = match candidate_vecs.iter().find(|(id, _)| *id == cand.node_id) {
                Some((_, v)) => v,
                None => continue,
            };

            let mut good = true;
            for sel in &selected {
                let sel_vec = match candidate_vecs.iter().find(|(id, _)| *id == sel.node_id) {
                    Some((_, v)) => v,
                    None => continue,
                };
                let d = distance(cand_vec, sel_vec, self.config.metric);
                if d < cand.dist {
                    good = false;
                    break;
                }
            }

            if good {
                selected.push(cand);
            }
        }

        if selected.len() < max_conn {
            let mut selected_bits = BitSet::with_capacity(sorted.len().max(64));
            for s in &selected {
                selected_bits.set(s.node_id);
            }
            for cand in &sorted {
                if selected.len() >= max_conn {
                    break;
                }
                if !selected_bits.set(cand.node_id) {
                    selected.push(*cand);
                }
            }
        }

        selected.iter().map(|d| d.node_id).collect()
    }

    pub(crate) fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter()
            .min_by(|a, b| {
                a.dist
                    .partial_cmp(&b.dist)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|dn| dn.node_id)
    }

    /// 随机层级生成（标准 HNSW 几何分布）
    pub(crate) fn random_level(&self) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x123456789ABCDEF0u64);
        let s = SEED.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed);
        let mut x = s;
        x ^= x >> 17;
        x = x.wrapping_mul(0x2545F4914F6CDD1D);
        x ^= x >> 31;
        let uniform = (x >> 11) as f64 / (1u64 << 53) as f64;
        let level = (-uniform.ln() * self.config.level_mult).floor() as usize;
        level.min(16)
    }

    pub(crate) fn alloc_node_id(&mut self) -> NodeId {
        self.free_list.pop().unwrap_or(self.nodes.len() as NodeId)
    }

    pub(crate) fn find_any_alive(&self, excluded: NodeId) -> Option<NodeId> {
        for (i, opt) in self.nodes.iter().enumerate() {
            if i as NodeId != excluded
                && opt.is_some()
                && self.id_map.contains_key(&opt.as_ref().unwrap().id)
            {
                return Some(i as NodeId);
            }
        }
        None
    }

    pub(crate) fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes
            .get(nid as usize)?
            .as_ref()
            .map(|n| n.vector.as_slice())
    }
}
