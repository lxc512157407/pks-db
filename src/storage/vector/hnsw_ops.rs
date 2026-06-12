//! HNSW 内部操作方法（拆分自 hnsw.rs）
//!
//! 包含：贪心搜索、层搜索、邻居链接、邻居选择等核心算法实现
//!
//! 性能优化：
//! - 用 bitset（Vec<u64>）替代 HashSet，避免哈希表开销
//! - link_neighbors 避免 clone，直接索引操作
//! - search_layer 避免 .cloned()，直接引用邻居列表

use std::collections::BinaryHeap;

use super::distance::{distance, DistNode, DistNodeMin};
use super::hnsw::{HnswIndex, NodeId, VectorId};

// ────────────────── Bitset 替代 HashSet ──────────────────

/// 紧凑位图，用于 visited 集合，比 HashSet 快 5-10x
pub(crate) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    #[inline]
    pub(crate) fn with_capacity(nbits: usize) -> Self {
        Self { words: vec![0u64; (nbits + 63) / 64] }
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
    ///
    /// 优化：用 BitSet 替代 HashSet，避免哈希表分配开销
    pub(crate) fn search_layer(&self, query: &[f32], entry: NodeId, ef: usize, layer: usize) -> BinaryHeap<DistNode> {
        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if cand.dist > furthest_dist && result.len() >= ef { break; }

            // 直接引用邻居列表，避免 .cloned()
            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if layer <= n.level => {
                    match n.neighbors.get(layer) {
                        Some(nbs) => nbs.as_slice(),
                        None => continue,
                    }
                }
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) { continue; }  // 已访问则跳过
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
    ///
    /// 优化：避免 clone vector/neighbors，直接索引计算距离
    pub(crate) fn link_neighbors(&mut self, nid: NodeId, neighbors: &[NodeId], l: usize, max_conn: usize) {
        for &nb in neighbors {
            // 检查邻居节点是否在该层存在
            {
                let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                    Some(n) => n,
                    None => continue,
                };
                if l > nb_node.level { continue; }
            }

            // 添加双向链接
            if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                if l <= nb_node.level {
                    nb_node.neighbors[l].push(nid);
                }
            }

            // 裁剪：如果邻居数超过 max_conn，用 heuristic 选择
            let neighbor_count = self.nodes.get(nb as usize).and_then(|opt| opt.as_ref())
                .map(|n| n.neighbors[l].len()).unwrap_or(0);
            if neighbor_count > max_conn {
                // 收集距离（不 clone vector，直接引用）
                let dists: Vec<DistNode> = {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    let nb_vec = &nb_node.vector;
                    nb_node.neighbors[l].iter()
                        .filter_map(|&x| {
                            let v = self.get_vector(x)?;
                            Some(DistNode { dist: distance(nb_vec, v, self.config.metric), node_id: x })
                        })
                        .collect()
                };
                let pruned = self.select_neighbors_heuristic(&dists, max_conn);
                if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                    nb_node.neighbors[l] = pruned;
                }
            }
        }
    }

    /// Heuristic neighbor selection (HNSW Algorithm 4)
    ///
    /// 优化：
    /// - 预分配 selected 容量
    /// - 批量收集向量引用，减少 get_vector 调用
    /// - 提前收集所有距离，避免重复计算
    pub(crate) fn select_neighbors_heuristic(&self, candidates: &[DistNode], max_conn: usize) -> Vec<NodeId> {
        if candidates.is_empty() { return vec![]; }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal));
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

        let max_conn = max_conn.min(sorted.len());
        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        // 批量收集向量引用
        let candidate_vecs: Vec<(NodeId, &[f32])> = sorted.iter()
            .filter_map(|c| self.get_vector(c.node_id).map(|v| (c.node_id, v)))
            .collect();

        for (_i, &cand) in sorted.iter().enumerate() {
            if selected.len() >= max_conn { break; }
            
            // 找到对应的向量
            let cand_vec = match candidate_vecs.iter().find(|(id, _)| *id == cand.node_id) {
                Some((_, v)) => v,
                None => continue,
            };

            let mut good = true;
            // 只需要检查已选择的邻居
            for sel in &selected {
                // 找到已选择的向量
                let sel_vec = match candidate_vecs.iter().find(|(id, _)| *id == sel.node_id) {
                    Some((_, v)) => v,
                    None => continue,
                };
                let d = distance(cand_vec, sel_vec, self.config.metric);
                if d < cand.dist { good = false; break; }
            }

            if good { selected.push(cand); }
        }

        // 如果 heuristic 选择的太少，填充剩余位置
        if selected.len() < max_conn {
            let mut selected_bits = BitSet::with_capacity(sorted.len().max(64));
            for s in &selected { selected_bits.set(s.node_id); }
            for cand in &sorted {
                if selected.len() >= max_conn { break; }
                if !selected_bits.set(cand.node_id) { selected.push(*cand); }
            }
        }

        selected.iter().map(|d| d.node_id).collect()
    }

    pub(crate) fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter().min_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal)).map(|dn| dn.node_id)
    }

    /// 随机层级生成（标准 HNSW 几何分布）
    ///
    /// 使用 `floor(-ln(uniform) * level_mult)` 生成服从指数衰减的层级分布，
    /// 即 P(level >= l) = (1/level_mult)^l，保证 HNSW 图结构最优。
    pub(crate) fn random_level(&self) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x123456789ABCDEF0u64);
        // SplitMix64 生成均匀分布的 [0, 1) 值
        let s = SEED.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed);
        let mut x = s;
        x ^= x >> 17; x = x.wrapping_mul(0x2545F4914F6CDD1D); x ^= x >> 31;
        let uniform = (x >> 11) as f64 / (1u64 << 53) as f64;
        // 标准 HNSW: level = floor(-ln(uniform) * level_mult)
        let level = (-uniform.ln() * self.config.level_mult).floor() as usize;
        level.min(16)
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

    pub(crate) fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes.get(nid as usize)?.as_ref().map(|n| n.vector.as_slice())
    }

    /// 压缩索引：清除碎片，重建连续内存布局
    ///
    /// 长期运行中反复 insert/remove 后，nodes 数组中会出现大量空槽位（None），
    /// free_list 也会持续增长。compact() 从所有存活向量重建全新索引，
    /// 消除碎片，恢复紧凑内存布局。
    ///
    /// # 返回
    /// - 碎片化率（compact 前的空槽位比例）
    pub fn compact(&mut self) -> f64 {
        let live: Vec<_> = self.snapshot();
        let old_capacity = self.nodes.len();
        let old_live = live.len();

        if old_live == 0 {
            self.nodes.clear();
            self.id_map.clear();
            self.free_list.clear();
            self.entry_point = None;
            self.max_level = 0;
            return 0.0;
        }

        let fragment_rate = if old_capacity > 0 {
            (old_capacity - old_live) as f64 / old_capacity as f64
        } else {
            0.0
        };

        // 保留配置，重建索引
        let config = self.config.clone();
        self.nodes.clear();
        self.nodes.reserve(old_live);  // 预分配容量
        self.id_map.clear();
        self.free_list.clear();
        self.entry_point = None;
        self.max_level = 0;
        self.config = config;

        // 重新插入所有存活向量
        for (id, vector) in live {
            self.insert(id, vector);
        }

        fragment_rate
    }

    // ────────────────── GPU 加速批量距离计算 ──────────────────

    /// 批量搜索：同时处理多个查询向量
    ///
    /// 当 batch_size 超过阈值时，使用 GPU 批量计算距离；
    /// 否则逐条使用 CPU HNSW 搜索。
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() { return vec![]; }

        // 小批量直接 CPU
        if queries.len() < 32 {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }

        // 大批量：收集所有候选节点的向量，GPU 批量计算距离
        // 先用 CPU 图遍历收集候选集，再用 GPU 批量排序
        let all_vectors = self.collect_all_vectors();
        if all_vectors.is_empty() {
            return queries.iter().map(|_| vec![]).collect();
        }

        let n = all_vectors.len();
        let dim = self.config.dim;
        // 打包为连续 f32 数组
        let mut data_flat: Vec<f32> = Vec::with_capacity(n * dim);
        for (_, v) in &all_vectors {
            data_flat.extend_from_slice(v);
        }

        let mut results = Vec::with_capacity(queries.len());
        for query in queries {
            // GPU/CPU 阈值路由
            let dists = super::super::gpu::batch_distance(query, &data_flat, dim);
            let mut pairs: Vec<(VectorId, f32)> = all_vectors.iter().zip(dists.iter())
                .map(|((id, _), &d)| (*id, d))
                .collect();
            pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            pairs.truncate(k);
            results.push(pairs);
        }
        results
    }

    /// 收集所有存活向量的 (id, vec) 对
    fn collect_all_vectors(&self) -> Vec<(VectorId, &[f32])> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref().map(|n| (n.id, n.vector.as_slice())))
            .collect()
    }
}
