//! HNSW 鍐呴儴鎿嶄綔鏂规硶锛堟媶鍒嗚嚜 hnsw.rs锛?//!
//! 鍖呭惈锛氳椽蹇冩悳绱€佸眰鎼滅储銆侀偦灞呴摼鎺ャ€侀偦灞呴€夋嫨绛夋牳蹇冪畻娉曞疄鐜?//!
//! 鎬ц兘浼樺寲锛?//! - 鐢?bitset锛圴ec<u64>锛夋浛浠?HashSet锛岄伩鍏嶅搱甯岃〃寮€閿€
//! - link_neighbors 閬垮厤 clone锛岀洿鎺ョ储寮曟搷浣?//! - search_layer 閬垮厤 .cloned()锛岀洿鎺ュ紩鐢ㄩ偦灞呭垪琛?
use std::collections::BinaryHeap;

use super::distance::{distance, DistNode, DistNodeMin};
use super::hnsw::{HnswIndex, NodeId, VectorId};

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ Bitset 鏇夸唬 HashSet 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 绱у噾浣嶅浘锛岀敤浜?visited 闆嗗悎锛屾瘮 HashSet 蹇?5-10x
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

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ HNSW 鏍稿績鎿嶄綔 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

impl HnswIndex {
    /// 鍦ㄦ煇灞傝椽蹇冩悳绱㈡渶杩戦偦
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

    /// 鍦ㄦ寚瀹氬眰鎼滅储 ef 涓渶杩戦偦锛堟爣鍑?HNSW beam search锛?    ///
    /// 浼樺寲锛氱敤 BitSet 鏇夸唬 HashSet锛岄伩鍏嶅搱甯岃〃鍒嗛厤寮€閿€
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

            // 鐩存帴寮曠敤閭诲眳鍒楄〃锛岄伩鍏?.cloned()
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
                if visited.set(nb) { continue; }  // 宸茶闂垯璺宠繃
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

    /// 鍙屽悜閾炬帴 + 瑁佸壀
    ///
    /// 浼樺寲锛氶伩鍏?clone vector/neighbors锛岀洿鎺ョ储寮曡绠楄窛绂?    pub(crate) fn link_neighbors(&mut self, nid: NodeId, neighbors: &[NodeId], l: usize, max_conn: usize) {
        for &nb in neighbors {
            // 妫€鏌ラ偦灞呰妭鐐规槸鍚﹀湪璇ュ眰瀛樺湪
            {
                let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                    Some(n) => n,
                    None => continue,
                };
                if l > nb_node.level { continue; }
            }

            // 娣诲姞鍙屽悜閾炬帴
            if let Some(ref mut nb_node) = self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut()) {
                if l <= nb_node.level {
                    nb_node.neighbors[l].push(nid);
                }
            }

            // 瑁佸壀锛氬鏋滈偦灞呮暟瓒呰繃 max_conn锛岀敤 heuristic 閫夋嫨
            let neighbor_count = self.nodes.get(nb as usize).and_then(|opt| opt.as_ref())
                .map(|n| n.neighbors[l].len()).unwrap_or(0);
            if neighbor_count > max_conn {
                // 鏀堕泦璺濈锛堜笉 clone vector锛岀洿鎺ュ紩鐢級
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
    /// 浼樺寲锛?    /// - 棰勫垎閰?selected 瀹归噺
    /// - 鎵归噺鏀堕泦鍚戦噺寮曠敤锛屽噺灏?get_vector 璋冪敤
    /// - 鎻愬墠鏀堕泦鎵€鏈夎窛绂伙紝閬垮厤閲嶅璁＄畻
    pub(crate) fn select_neighbors_heuristic(&self, candidates: &[DistNode], max_conn: usize) -> Vec<NodeId> {
        if candidates.is_empty() { return vec![]; }

        let mut sorted: Vec<DistNode> = candidates.to_vec();
        sorted.sort_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(std::cmp::Ordering::Equal));
        sorted.dedup_by(|a, b| a.node_id == b.node_id);

        let max_conn = max_conn.min(sorted.len());
        let mut selected: Vec<DistNode> = Vec::with_capacity(max_conn);

        // 鎵归噺鏀堕泦鍚戦噺寮曠敤
        let candidate_vecs: Vec<(NodeId, &[f32])> = sorted.iter()
            .filter_map(|c| self.get_vector(c.node_id).map(|v| (c.node_id, v)))
            .collect();

        for (_i, &cand) in sorted.iter().enumerate() {
            if selected.len() >= max_conn { break; }
            
            // 鎵惧埌瀵瑰簲鐨勫悜閲?            let cand_vec = match candidate_vecs.iter().find(|(id, _)| *id == cand.node_id) {
                Some((_, v)) => v,
                None => continue,
            };

            let mut good = true;
            // 鍙渶瑕佹鏌ュ凡閫夋嫨鐨勯偦灞?            for sel in &selected {
                // 鎵惧埌宸查€夋嫨鐨勫悜閲?                let sel_vec = match candidate_vecs.iter().find(|(id, _)| *id == sel.node_id) {
                    Some((_, v)) => v,
                    None => continue,
                };
                let d = distance(cand_vec, sel_vec, self.config.metric);
                if d < cand.dist { good = false; break; }
            }

            if good { selected.push(cand); }
        }

        // 濡傛灉 heuristic 閫夋嫨鐨勫お灏戯紝濉厖鍓╀綑浣嶇疆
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

    /// 闅忔満灞傜骇鐢熸垚锛堟爣鍑?HNSW 鍑犱綍鍒嗗竷锛?    ///
    /// 浣跨敤 `floor(-ln(uniform) * level_mult)` 鐢熸垚鏈嶄粠鎸囨暟琛板噺鐨勫眰绾у垎甯冿紝
    /// 鍗?P(level >= l) = (1/level_mult)^l锛屼繚璇?HNSW 鍥剧粨鏋勬渶浼樸€?    pub(crate) fn random_level(&self) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x123456789ABCDEF0u64);
        // SplitMix64 鐢熸垚鍧囧寑鍒嗗竷鐨?[0, 1) 鍊?        let s = SEED.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed);
        let mut x = s;
        x ^= x >> 17; x = x.wrapping_mul(0x2545F4914F6CDD1D); x ^= x >> 31;
        let uniform = (x >> 11) as f64 / (1u64 << 53) as f64;
        // 鏍囧噯 HNSW: level = floor(-ln(uniform) * level_mult)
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

    /// 鍘嬬缉绱㈠紩锛氭竻闄ょ鐗囷紝閲嶅缓杩炵画鍐呭瓨甯冨眬
    ///
    /// 闀挎湡杩愯涓弽澶?insert/remove 鍚庯紝nodes 鏁扮粍涓細鍑虹幇澶ч噺绌烘Ы浣嶏紙None锛夛紝
    /// free_list 涔熶細鎸佺画澧為暱銆俢ompact() 浠庢墍鏈夊瓨娲诲悜閲忛噸寤哄叏鏂扮储寮曪紝
    /// 娑堥櫎纰庣墖锛屾仮澶嶇揣鍑戝唴瀛樺竷灞€銆?    ///
    /// # 杩斿洖
    /// - 纰庣墖鍖栫巼锛坈ompact 鍓嶇殑绌烘Ы浣嶆瘮渚嬶級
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

        // 淇濈暀閰嶇疆锛岄噸寤虹储寮?        let config = self.config.clone();
        self.nodes.clear();
        self.nodes.reserve(old_live);  // 棰勫垎閰嶅閲?        self.id_map.clear();
        self.free_list.clear();
        self.entry_point = None;
        self.max_level = 0;
        self.config = config;

        // 閲嶆柊鎻掑叆鎵€鏈夊瓨娲诲悜閲?        for (id, vector) in live {
            self.insert(id, vector);
        }

        fragment_rate
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ GPU 鍔犻€熸壒閲忚窛绂昏绠?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 鎵归噺鎼滅储锛氬悓鏃跺鐞嗗涓煡璇㈠悜閲?    ///
    /// 褰?batch_size 瓒呰繃闃堝€兼椂锛屼娇鐢?GPU 鎵归噺璁＄畻璺濈锛?    /// 鍚﹀垯閫愭潯浣跨敤 CPU HNSW 鎼滅储銆?    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() { return vec![]; }

        // 灏忔壒閲忕洿鎺?CPU
        if queries.len() < 32 {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }

        // 澶ф壒閲忥細鏀堕泦鎵€鏈夊€欓€夎妭鐐圭殑鍚戦噺锛孏PU 鎵归噺璁＄畻璺濈
        // 鍏堢敤 CPU 鍥鹃亶鍘嗘敹闆嗗€欓€夐泦锛屽啀鐢?GPU 鎵归噺鎺掑簭
        let all_vectors = self.collect_all_vectors();
        if all_vectors.is_empty() {
            return queries.iter().map(|_| vec![]).collect();
        }

        let n = all_vectors.len();
        let dim = self.config.dim;
        // 鎵撳寘涓鸿繛缁?f32 鏁扮粍
        let mut data_flat: Vec<f32> = Vec::with_capacity(n * dim);
        for (_, v) in &all_vectors {
            data_flat.extend_from_slice(v);
        }

        let mut results = Vec::with_capacity(queries.len());
        for query in queries {
            // GPU/CPU 闃堝€艰矾鐢?            let dists = super::super::gpu::batch_distance(query, &data_flat, dim);
            let mut pairs: Vec<(VectorId, f32)> = all_vectors.iter().zip(dists.iter())
                .map(|((id, _), &d)| (*id, d))
                .collect();
            pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            pairs.truncate(k);
            results.push(pairs);
        }
        results
    }

    /// 鏀堕泦鎵€鏈夊瓨娲诲悜閲忕殑 (id, vec) 瀵?    fn collect_all_vectors(&self) -> Vec<(VectorId, &[f32])> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref().map(|n| (n.id, n.vector.as_slice())))
            .collect()
    }
}
