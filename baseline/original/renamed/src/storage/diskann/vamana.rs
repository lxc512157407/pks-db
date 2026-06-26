// Vamana Graph - DiskANN core graph structure
//
// Single-layer directed graph for disk-friendly ANN search.
// Uses PQ distance for graph navigation and alpha-diversity for neighbor selection.

use std::collections::{BinaryHeap, HashSet};

use serde::{Deserialize, Serialize};

use super::helpers::{OrderedFloat, SimpleRng};
use super::pq::PqCodec;
use crate::storage::vector::DistanceMetric;

// ========================================================================
// Vamana Configuration
// ========================================================================

/// Vamana graph configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaConfig {
    pub max_degree: usize,
    pub beam_width: usize,
    pub alpha: f32,
    pub(crate) metric_code: u8,
    pub dim: usize,
}

impl Default for VamanaConfig {
    fn default() -> Self {
        VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0,
            dim: 128,
        }
    }
}

impl VamanaConfig {
    pub fn new(
        dim: usize,
        max_degree: usize,
        beam_width: usize,
        alpha: f32,
        metric: DistanceMetric,
    ) -> Self {
        VamanaConfig {
            dim,
            max_degree,
            beam_width,
            alpha,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
                DistanceMetric::InnerProduct => 2,
            },
        }
    }

    pub fn metric(&self) -> DistanceMetric {
        match self.metric_code {
            1 => DistanceMetric::L2,
            2 => DistanceMetric::InnerProduct,
            _ => DistanceMetric::Cosine,
        }
    }
}

// ========================================================================
// Vamana Graph
// ========================================================================

/// Vamana graph node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaNode {
    pub id: u64,
    pub pq_code: Vec<u8>,
    pub neighbors: Vec<u32>,
}

/// Vamana graph index - single-layer directed graph for disk-friendly ANN search
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaGraph {
    pub(crate) nodes: Vec<VamanaNode>,
    id_map: std::collections::HashMap<u64, u32>,
    entry_point: u32,
    pub(crate) config: VamanaConfig,
    pub(crate) pq_codec: PqCodec,
}

impl VamanaGraph {
    pub fn new(config: VamanaConfig, pq_codec: PqCodec) -> Self {
        VamanaGraph {
            nodes: Vec::new(),
            id_map: std::collections::HashMap::new(),
            entry_point: 0,
            config,
            pq_codec,
        }
    }

    /// Build graph from vectors (simplified Vamana algorithm)
    pub fn build(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() {
            return;
        }

        self.nodes.clear();
        self.id_map.clear();

        let all_vecs: Vec<Vec<f32>> = vectors.iter().map(|(_, v)| v.clone()).collect();
        self.pq_codec.train(&all_vecs);

        for (id, vec) in vectors {
            let idx = self.nodes.len() as u32;
            let pq_code = self.pq_codec.encode(vec);
            self.nodes.push(VamanaNode {
                id: *id,
                pq_code,
                neighbors: Vec::new(),
            });
            self.id_map.insert(*id, idx);
        }

        let n = self.nodes.len();
        let max_degree = self.config.max_degree;
        let mut rng = SimpleRng::new();

        self.random_init_neighbors(n, max_degree, &mut rng);
        self.optimize_neighbors(n, max_degree);

        self.entry_point = self.find_medoid();
    }

    fn random_init_neighbors(&mut self, n: usize, max_degree: usize, rng: &mut SimpleRng) {
        for i in 0..n {
            let mut neighbors = Vec::with_capacity(max_degree);
            for _ in 0..max_degree.min(n - 1) {
                let mut nb;
                loop {
                    nb = (rng.next_u64() as usize) % n;
                    if nb != i && !neighbors.contains(&(nb as u32)) {
                        break;
                    }
                }
                neighbors.push(nb as u32);
            }
            self.nodes[i].neighbors = neighbors;
        }
    }

    fn optimize_neighbors(&mut self, n: usize, max_degree: usize) {
        for _round in 0..2 {
            for i in 0..n {
                let query_code = self.nodes[i].pq_code.clone();
                let candidates = self.search_with_pq(&query_code, max_degree * 2);
                let new_neighbors = self.alpha_select(i as u32, &candidates);
                self.nodes[i].neighbors = new_neighbors;
            }
        }
    }

    fn search_with_pq(&self, query_code: &[u8], k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        if n == 0 {
            return vec![];
        }

        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();

        let entry = self.entry_point;
        let entry_dist = self.pq_distance(query_code, &self.nodes[entry as usize].pq_code);

        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));

        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= k {
                if let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek() {
                    if dist > -*furthest {
                        break;
                    }
                }
            }

            for &nb in &self.nodes[node_idx as usize].neighbors {
                if visited.insert(nb) {
                    let nb_dist = self.pq_distance(query_code, &self.nodes[nb as usize].pq_code);
                    if best.len() < k || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > k {
                            best.pop();
                        }
                    }
                }
            }
        }

        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect()
    }

    fn alpha_select(&self, query_idx: u32, candidates: &[(u32, f32)]) -> Vec<u32> {
        let alpha = self.config.alpha;
        let max_degree = self.config.max_degree;

        let mut selected: Vec<u32> = Vec::with_capacity(max_degree);

        for &(cand_idx, cand_dist) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            if cand_idx == query_idx {
                continue;
            }

            let cand_code = &self.nodes[cand_idx as usize].pq_code;
            let mut diverse = true;
            for &sel_idx in &selected {
                let sel_code = &self.nodes[sel_idx as usize].pq_code;
                let inter_dist = self.pq_distance(cand_code, sel_code);
                if inter_dist < alpha * cand_dist {
                    diverse = false;
                    break;
                }
            }
            if diverse {
                selected.push(cand_idx);
            }
        }

        if selected.len() < max_degree.min(candidates.len()) {
            let sel_set: HashSet<u32> = selected.iter().copied().collect();
            for &(cand_idx, _) in candidates {
                if selected.len() >= max_degree {
                    break;
                }
                if cand_idx != query_idx && !sel_set.contains(&cand_idx) {
                    selected.push(cand_idx);
                }
            }
        }

        selected
    }

    fn pq_distance(&self, code_a: &[u8], code_b: &[u8]) -> f32 {
        let num_subspaces = self.pq_codec.config.num_subspaces;
        let sub_dim = self.pq_codec.config.sub_dim();

        if self.config.metric_code == 2 {
            // 鍐呯Н璺濈锛?dot product
            let mut total_dot = 0.0f32;
            for s in 0..num_subspaces {
                let ca = code_a[s] as usize;
                let cb = code_b[s] as usize;
                if ca < self.pq_codec.codebooks[s].len()
                    && cb < self.pq_codec.codebooks[s].len()
                {
                    let a = &self.pq_codec.codebooks[s][ca];
                    let b = &self.pq_codec.codebooks[s][cb];
                    for i in 0..sub_dim {
                        total_dot += a[i] * b[i];
                    }
                }
            }
            return -total_dot;
        }

        // L2 / Cosine锛氬钩鏂硅窛绂?        let mut total = 0.0f32;
        for s in 0..num_subspaces {
            let ca = code_a[s] as usize;
            let cb = code_b[s] as usize;
            if ca < self.pq_codec.codebooks[s].len()
                && cb < self.pq_codec.codebooks[s].len()
            {
                let a = &self.pq_codec.codebooks[s][ca];
                let b = &self.pq_codec.codebooks[s][cb];
                for i in 0..sub_dim {
                    let diff = a[i] - b[i];
                    total += diff * diff;
                }
            }
        }

        if self.config.metric_code == 1 {
            total.sqrt()
        } else {
            total
        }
    }

    fn find_medoid(&self) -> u32 {
        let n = self.nodes.len();
        if n == 0 {
            return 0;
        }

        let sample_size = n.min(100);
        let mut best_idx = 0u32;
        let mut best_total = f32::MAX;

        for i in 0..sample_size {
            let mut total = 0.0f32;
            for j in 0..sample_size {
                if i != j {
                    total += self.pq_distance(&self.nodes[i].pq_code, &self.nodes[j].pq_code);
                }
            }
            if total < best_total {
                best_total = total;
                best_idx = i as u32;
            }
        }
        best_idx
    }

    fn best_max_dist(&self, heap: &BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>>) -> f32 {
        heap.peek()
            .map(|std::cmp::Reverse((OrderedFloat(d), _))| -*d)
            .unwrap_or(f32::MAX)
    }

    /// Search using PQ code approximate distance
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        let n = self.nodes.len();
        if n == 0 {
            return vec![];
        }

        let dist_table = self.pq_codec.distance_table(query);

        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();

        let entry = self.entry_point;
        let entry_dist = PqCodec::distance_with_table(&dist_table, &self.nodes[entry as usize].pq_code);

        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));

        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= k {
                if let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek() {
                    if dist > -*furthest {
                        break;
                    }
                }
            }

            for &nb in &self.nodes[node_idx as usize].neighbors {
                if visited.insert(nb) {
                    let nb_dist = PqCodec::distance_with_table(
                        &dist_table,
                        &self.nodes[nb as usize].pq_code,
                    );
                    if best.len() < k || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > k {
                            best.pop();
                        }
                    }
                }
            }
        }

        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (self.nodes[idx as usize].id, -d))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn memory_usage(&self) -> usize {
        let pq_size: usize = self.nodes.iter().map(|n| n.pq_code.len()).sum();
        let graph_size: usize = self.nodes.iter().map(|n| n.neighbors.len() * 4).sum();
        pq_size + graph_size + self.nodes.len() * std::mem::size_of::<VamanaNode>()
    }
}
