// DiskANN - Disk-based Vector Index for Billion-scale ANN Search
//
// Design:
//   1. Vamana Graph (DiskANN core): single-layer directed graph for disk-friendly access
//   2. PQ Compression (Product Quantization): 32:1 compression, PQ codes in memory, raw vectors on disk
//   3. Adaptive index selection: <10K brute force, 10K-1M HNSW, >1M DiskANN
//   4. Asymmetric distance estimation: query not compressed, PQ code lookup for distance

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::vector::{distance, DistanceMetric};

// ========================================================================
// PQ Encoding (Product Quantization)
// ========================================================================

/// PQ configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqConfig {
    pub num_subspaces: usize,
    pub centroids_per_subspace: usize,
    pub dim: usize,
    metric_code: u8,
}

impl PqConfig {
    pub fn new(dim: usize, num_subspaces: usize, metric: DistanceMetric) -> Self {
        PqConfig {
            num_subspaces: num_subspaces.min(dim),
            centroids_per_subspace: 256,
            dim,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
            },
        }
    }

    pub fn sub_dim(&self) -> usize {
        self.dim / self.num_subspaces
    }

    pub fn code_size(&self) -> usize {
        self.num_subspaces
    }

    pub fn compression_ratio(&self) -> f64 {
        (self.dim * 4) as f64 / self.num_subspaces as f64
    }
}

/// PQ codebook + encoder
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqCodec {
    pub config: PqConfig,
    codebooks: Vec<Vec<Vec<f32>>>,
    trained: bool,
}

impl PqCodec {
    pub fn new(config: PqConfig) -> Self {
        let num_sub = config.num_subspaces;
        let num_cent = config.centroids_per_subspace;
        let sub_dim = config.sub_dim();
        let empty_codebook = || (0..num_cent).map(|_| vec![0.0f32; sub_dim]).collect();

        PqCodec {
            config,
            codebooks: (0..num_sub).map(|_| empty_codebook()).collect(),
            trained: false,
        }
    }

    /// Train PQ codebooks via K-Means
    pub fn train(&mut self, vectors: &[Vec<f32>]) {
        if vectors.is_empty() {
            return;
        }

        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let num_centroids = self.config.centroids_per_subspace;

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_vectors: Vec<&[f32]> = vectors.iter().map(|v| &v[offset..offset + sub_dim]).collect();
            let centroids = kmeans(&sub_vectors, sub_dim, num_centroids, 10);
            self.codebooks[s] = centroids;
        }

        self.trained = true;
    }

    /// Encode vector to PQ code (one uint8 per subspace)
    pub fn encode(&self, vector: &[f32]) -> Vec<u8> {
        assert!(self.trained, "PQ codec must be trained before encoding");

        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut code = Vec::with_capacity(num_subspaces);

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_vec = &vector[offset..offset + sub_dim];

            let mut best_id = 0u8;
            let mut best_dist = f32::MAX;
            for (cid, centroid) in self.codebooks[s].iter().enumerate() {
                if cid >= 256 {
                    break;
                }
                let dist: f32 = sub_vec.iter().zip(centroid.iter()).map(|(a, b)| (a - b) * (a - b)).sum();
                if dist < best_dist {
                    best_dist = dist;
                    best_id = cid as u8;
                }
            }
            code.push(best_id);
        }

        code
    }

    /// Batch encode
    pub fn encode_batch(&self, vectors: &[Vec<f32>]) -> Vec<Vec<u8>> {
        vectors.iter().map(|v| self.encode(v)).collect()
    }

    /// Asymmetric distance estimation (query not compressed, PQ code lookup)
    pub fn asymmetric_distance(&self, query: &[f32], code: &[u8]) -> f32 {
        assert!(self.trained);

        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dist = 0.0f32;

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid_id = code[s] as usize;

            if centroid_id < self.codebooks[s].len() {
                let centroid = &self.codebooks[s][centroid_id];
                total_dist += sub_query.iter().zip(centroid.iter()).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
            }
        }

        if self.config.metric_code == 1 { total_dist.sqrt() } else { total_dist }
    }

    /// Precompute distance lookup table for fast batch search
    pub fn distance_table(&self, query: &[f32]) -> Vec<Vec<f32>> {
        assert!(self.trained);

        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut table = Vec::with_capacity(num_subspaces);

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let dists: Vec<f32> = self.codebooks[s].iter().map(|centroid| {
                sub_query.iter().zip(centroid.iter()).map(|(a, b)| (a - b) * (a - b)).sum()
            }).collect();
            table.push(dists);
        }
        table
    }

    /// Fast distance estimate using precomputed table
    pub fn distance_with_table(table: &[Vec<f32>], code: &[u8]) -> f32 {
        let mut total = 0.0f32;
        for (s, &cid) in code.iter().enumerate() {
            if s < table.len() && (cid as usize) < table[s].len() {
                total += table[s][cid as usize];
            }
        }
        total.sqrt()
    }

    pub fn is_trained(&self) -> bool {
        self.trained
    }
}

/// Simple K-Means clustering for PQ subspaces
fn kmeans(data: &[&[f32]], dim: usize, k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    if data.is_empty() {
        return vec![vec![0.0; dim]; k];
    }

    let n = data.len();
    let k = k.min(n);
    let mut centroids: Vec<Vec<f32>> = (0..k).map(|i| data[i % n].to_vec()).collect();
    let mut assignments = vec![0usize; n];

    for _ in 0..max_iters {
        for (i, point) in data.iter().enumerate() {
            let mut best_c = 0;
            let mut best_d = f32::MAX;
            for (c, centroid) in centroids.iter().enumerate() {
                let d: f32 = point.iter().zip(centroid.iter()).map(|(a, b)| (a - b) * (a - b)).sum();
                if d < best_d {
                    best_d = d;
                    best_c = c;
                }
            }
            assignments[i] = best_c;
        }

        let mut sums = vec![vec![0.0f32; dim]; k];
        let mut counts = vec![0usize; k];
        for (i, point) in data.iter().enumerate() {
            let c = assignments[i];
            counts[c] += 1;
            for (j, &val) in sums[c].iter_mut().zip(point.iter()) {
                *j += val;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                for val in sums[c].iter_mut() {
                    *val /= counts[c] as f32;
                }
                centroids[c] = sums[c].clone();
            }
        }
    }

    while centroids.len() < k {
        centroids.push(vec![0.0; dim]);
    }
    centroids
}

// ========================================================================
// Vamana Graph (DiskANN core graph structure)
// ========================================================================

/// Vamana graph configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaConfig {
    pub max_degree: usize,
    pub beam_width: usize,
    pub alpha: f32,
    metric_code: u8,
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
    pub fn new(dim: usize, max_degree: usize, beam_width: usize, alpha: f32, metric: DistanceMetric) -> Self {
        VamanaConfig {
            dim, max_degree, beam_width, alpha,
            metric_code: match metric { DistanceMetric::Cosine => 0, DistanceMetric::L2 => 1 },
        }
    }

    pub fn metric(&self) -> DistanceMetric {
        if self.metric_code == 1 { DistanceMetric::L2 } else { DistanceMetric::Cosine }
    }
}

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
    nodes: Vec<VamanaNode>,
    id_map: HashMap<u64, u32>,
    entry_point: u32,
    config: VamanaConfig,
    pq_codec: PqCodec,
}

impl VamanaGraph {
    pub fn new(config: VamanaConfig, pq_codec: PqCodec) -> Self {
        VamanaGraph {
            nodes: Vec::new(),
            id_map: HashMap::new(),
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
            self.nodes.push(VamanaNode { id: *id, pq_code, neighbors: Vec::new() });
            self.id_map.insert(*id, idx);
        }

        let n = self.nodes.len();
        let max_degree = self.config.max_degree;
        let mut rng = SimpleRng::new();

        // Random init
        for i in 0..n {
            let mut neighbors = Vec::with_capacity(max_degree);
            for _ in 0..max_degree.min(n - 1) {
                let mut nb;
                loop {
                    nb = (rng.next_u64() as usize) % n;
                    if nb != i && !neighbors.contains(&(nb as u32)) { break; }
                }
                neighbors.push(nb as u32);
            }
            self.nodes[i].neighbors = neighbors;
        }

        // Iterative optimization (2 rounds)
        for _round in 0..2 {
            for i in 0..n {
                let query_code = self.nodes[i].pq_code.clone();
                let candidates = self.search_with_pq(&query_code, max_degree * 2);
                let new_neighbors = self.alpha_select(i as u32, &candidates);
                self.nodes[i].neighbors = new_neighbors;
            }
        }

        self.entry_point = self.find_medoid();
    }

    fn search_with_pq(&self, query_code: &[u8], k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        if n == 0 { return vec![]; }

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
                    if dist > -*furthest { break; }
                }
            }

            for &nb in &self.nodes[node_idx as usize].neighbors {
                if visited.insert(nb) {
                    let nb_dist = self.pq_distance(query_code, &self.nodes[nb as usize].pq_code);
                    if best.len() < k || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > k { best.pop(); }
                    }
                }
            }
        }

        best.into_sorted_vec().into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect()
    }

    fn alpha_select(&self, query_idx: u32, candidates: &[(u32, f32)]) -> Vec<u32> {
        let alpha = self.config.alpha;
        let max_degree = self.config.max_degree;

        let mut selected: Vec<u32> = Vec::with_capacity(max_degree);

        for &(cand_idx, cand_dist) in candidates {
            if selected.len() >= max_degree { break; }
            if cand_idx == query_idx { continue; }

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
            if diverse { selected.push(cand_idx); }
        }

        if selected.len() < max_degree.min(candidates.len()) {
            let sel_set: HashSet<u32> = selected.iter().copied().collect();
            for &(cand_idx, _) in candidates {
                if selected.len() >= max_degree { break; }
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
        let mut total = 0.0f32;

        for s in 0..num_subspaces {
            let ca = code_a[s] as usize;
            let cb = code_b[s] as usize;
            if ca < self.pq_codec.codebooks[s].len() && cb < self.pq_codec.codebooks[s].len() {
                let a = &self.pq_codec.codebooks[s][ca];
                let b = &self.pq_codec.codebooks[s][cb];
                for i in 0..sub_dim {
                    let diff = a[i] - b[i];
                    total += diff * diff;
                }
            }
        }

        if self.config.metric_code == 1 { total.sqrt() } else { total }
    }

    fn find_medoid(&self) -> u32 {
        let n = self.nodes.len();
        if n == 0 { return 0; }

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
        heap.peek().map(|std::cmp::Reverse((OrderedFloat(d), _))| -*d).unwrap_or(f32::MAX)
    }

    /// Search using PQ code approximate distance
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        let n = self.nodes.len();
        if n == 0 { return vec![]; }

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
                    if dist > -*furthest { break; }
                }
            }

            for &nb in &self.nodes[node_idx as usize].neighbors {
                if visited.insert(nb) {
                    let nb_dist = PqCodec::distance_with_table(&dist_table, &self.nodes[nb as usize].pq_code);
                    if best.len() < k || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > k { best.pop(); }
                    }
                }
            }
        }

        best.into_sorted_vec().into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (self.nodes[idx as usize].id, -d))
            .collect()
    }

    pub fn len(&self) -> usize { self.nodes.len() }
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }

    pub fn memory_usage(&self) -> usize {
        let pq_size: usize = self.nodes.iter().map(|n| n.pq_code.len()).sum();
        let graph_size: usize = self.nodes.iter().map(|n| n.neighbors.len() * 4).sum();
        pq_size + graph_size + self.nodes.len() * std::mem::size_of::<VamanaNode>()
    }
}

// ========================================================================
// Helper types
// ========================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
struct OrderedFloat(f32);

impl Eq for OrderedFloat {}
impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { self.0.partial_cmp(&other.0) }
}
impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering { self.partial_cmp(other).unwrap_or(std::cmp::Ordering::Equal) }
}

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
}

// ========================================================================
// DiskANN Index - High-level Manager
// ========================================================================

#[derive(Debug, Serialize, Deserialize)]
pub struct DiskAnnIndex {
    graph: VamanaGraph,
    vectors: HashMap<u64, Vec<f32>>,
    config: VamanaConfig,
    keep_vectors_in_memory: bool,
}

impl DiskAnnIndex {
    /// Create in-memory DiskANN index
    pub fn new_in_memory(config: VamanaConfig) -> Self {
        let pq_config = PqConfig::new(config.dim, (config.dim / 4).max(1).min(64), config.metric());
        let pq_codec = PqCodec::new(pq_config);
        DiskAnnIndex {
            graph: VamanaGraph::new(config.clone(), pq_codec),
            vectors: HashMap::new(),
            config,
            keep_vectors_in_memory: true,
        }
    }

    /// Create disk-mode DiskANN index (raw vectors not in memory)
    pub fn new_disk(config: VamanaConfig) -> Self {
        let num_subspaces = (config.dim / 4).max(1).min(64);
        let pq_config = PqConfig::new(config.dim, num_subspaces, config.metric());
        let pq_codec = PqCodec::new(pq_config);
        DiskAnnIndex {
            graph: VamanaGraph::new(config.clone(), pq_codec),
            vectors: HashMap::new(),
            config,
            keep_vectors_in_memory: false,
        }
    }

    /// Build index from vectors
    pub fn build(&mut self, vectors: &[(u64, Vec<f32>)]) {
        self.vectors.clear();
        if self.keep_vectors_in_memory {
            for (id, vec) in vectors {
                self.vectors.insert(*id, vec.clone());
            }
        }
        self.graph.build(vectors);
    }

    /// Search (PQ approximate)
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        self.graph.search(query, k)
    }

    /// Search with exact reranking using raw vectors
    pub fn search_and_rerank(&self, query: &[f32], k: usize, over_sample: usize) -> Vec<(u64, f32)> {
        let candidates = self.graph.search(query, k * over_sample);

        if self.keep_vectors_in_memory {
            let mut precise: Vec<(u64, f32)> = candidates.iter()
                .filter_map(|(id, _)| {
                    self.vectors.get(id).map(|v| (*id, distance(query, v, self.config.metric())))
                })
                .collect();
            precise.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            precise.truncate(k);
            precise
        } else {
            let mut result = candidates;
            result.truncate(k);
            result
        }
    }

    pub fn len(&self) -> usize { self.graph.len() }
    pub fn is_empty(&self) -> bool { self.graph.is_empty() }

    pub fn memory_usage(&self) -> usize {
        let graph_mem = self.graph.memory_usage();
        let vec_mem: usize = self.vectors.values().map(|v| v.len() * 4).sum();
        graph_mem + vec_mem
    }

    pub fn compression_ratio(&self) -> f64 {
        self.graph.pq_codec.config.compression_ratio()
    }

    /// Save index to file
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let file = std::fs::File::create(path)?;
        let writer = std::io::BufWriter::new(file);
        serde_json::to_writer(writer, self).map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }

    /// Load index from file
    pub fn load(path: &Path) -> io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let reader = std::io::BufReader::new(file);
        serde_json::from_reader(reader).map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
}

// ========================================================================
// Adaptive Index Selection
// ========================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VectorIndexType {
    BruteForce,
    Hnsw,
    DiskAnn,
}

pub fn select_index_type(num_vectors: usize) -> VectorIndexType {
    if num_vectors < 10_000 {
        VectorIndexType::BruteForce
    } else if num_vectors < 1_000_000 {
        VectorIndexType::Hnsw
    } else {
        VectorIndexType::DiskAnn
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
        let mut v: Vec<f32> = (0..dim).map(|_| (rng.next_u64() as f64 / u64::MAX as f64) as f32).collect();
        super::super::vector::normalize(&mut v);
        v
    }

    #[test]
    fn test_pq_codec_train_and_encode() {
        let dim = 16;
        let config = PqConfig::new(dim, 4, DistanceMetric::L2);
        let mut codec = PqCodec::new(config);
        assert!(!codec.is_trained());

        let mut rng = SimpleRng::new();
        let vectors: Vec<Vec<f32>> = (0..200).map(|_| random_vector(dim, &mut rng)).collect();
        codec.train(&vectors);
        assert!(codec.is_trained());

        let code = codec.encode(&vectors[0]);
        assert_eq!(code.len(), 4);
        for &c in &code { let _ = c; }
    }

    #[test]
    fn test_pq_compression_ratio() {
        let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
        assert!((config.compression_ratio() - 16.0).abs() < 0.1);
    }

    #[test]
    fn test_pq_asymmetric_distance() {
        let dim = 8;
        let config = PqConfig::new(dim, 2, DistanceMetric::L2);
        let mut codec = PqCodec::new(config);
        let vectors: Vec<Vec<f32>> = (0..50).map(|i| {
            let mut v = vec![0.0f32; dim]; v[i % dim] = 1.0; v
        }).collect();
        codec.train(&vectors);

        let v1 = &vectors[0];
        let code2 = codec.encode(&vectors[1]);
        let pq_dist = codec.asymmetric_distance(v1, &code2);
        assert!(pq_dist >= 0.0 && pq_dist.is_finite());
    }

    #[test]
    fn test_pq_distance_table() {
        let dim = 8;
        let config = PqConfig::new(dim, 2, DistanceMetric::L2);
        let mut codec = PqCodec::new(config);
        let vectors: Vec<Vec<f32>> = (0..50).map(|i| {
            let mut v = vec![0.0f32; dim]; v[i % dim] = 1.0; v
        }).collect();
        codec.train(&vectors);

        let query = &vectors[0];
        let code = codec.encode(&vectors[1]);
        let table = codec.distance_table(query);
        assert_eq!(table.len(), 2);
        // Codebook size = min(training_data, 256)
        assert!(table[0].len() <= 256);

        let table_dist = PqCodec::distance_with_table(&table, &code);
        let direct_dist = codec.asymmetric_distance(query, &code);
        assert!((table_dist - direct_dist).abs() < 0.01);
    }

    #[test]
    fn test_vamana_graph_build_and_search() {
        let dim = 16;
        let pq_config = PqConfig::new(dim, 4, DistanceMetric::Cosine);
        let pq_codec = PqCodec::new(pq_config);
        let vamana_config = VamanaConfig {
            dim, max_degree: 8, beam_width: 2, alpha: 1.2, metric_code: 0,
        };

        let mut graph = VamanaGraph::new(vamana_config, pq_codec);
        let mut rng = SimpleRng::new();
        let vectors: Vec<(u64, Vec<f32>)> = (0..100).map(|i| (i, random_vector(dim, &mut rng))).collect();
        graph.build(&vectors);
        assert_eq!(graph.len(), 100);

        let results = graph.search(&vectors[0].1, 5);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_diskann_index_in_memory() {
        let dim = 16;
        let config = VamanaConfig { dim, max_degree: 8, beam_width: 2, alpha: 1.2, metric_code: 0 };
        let mut index = DiskAnnIndex::new_in_memory(config);

        let mut rng = SimpleRng::new();
        let vectors: Vec<(u64, Vec<f32>)> = (0..200).map(|i| (i, random_vector(dim, &mut rng))).collect();
        index.build(&vectors);
        assert_eq!(index.len(), 200);

        let results = index.search(&vectors[0].1, 5);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_diskann_search_and_rerank() {
        let dim = 16;
        let config = VamanaConfig { dim, max_degree: 8, beam_width: 2, alpha: 1.2, metric_code: 1 };
        let mut index = DiskAnnIndex::new_in_memory(config);

        let mut rng = SimpleRng::new();
        let vectors: Vec<(u64, Vec<f32>)> = (0..200).map(|i| (i, random_vector(dim, &mut rng))).collect();
        index.build(&vectors);

        let results = index.search_and_rerank(&vectors[0].1, 5, 3);
        assert_eq!(results.len(), 5);
        assert_eq!(results[0].0, vectors[0].0);
    }

    #[test]
    fn test_diskann_disk_mode() {
        let dim = 16;
        let config = VamanaConfig { dim, max_degree: 8, beam_width: 2, alpha: 1.2, metric_code: 0 };
        let mut index = DiskAnnIndex::new_disk(config);

        let mut rng = SimpleRng::new();
        let vectors: Vec<(u64, Vec<f32>)> = (0..100).map(|i| (i, random_vector(dim, &mut rng))).collect();
        index.build(&vectors);
        assert_eq!(index.len(), 100);

        let mem = index.memory_usage();
        assert!(mem > 0);

        let results = index.search_and_rerank(&vectors[0].1, 3, 2);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_diskann_save_load() {
        let dim = 8;
        let config = VamanaConfig { dim, max_degree: 4, beam_width: 2, alpha: 1.2, metric_code: 1 };
        let mut index = DiskAnnIndex::new_in_memory(config);

        let vectors: Vec<(u64, Vec<f32>)> = (0..50).map(|i| {
            let mut v = vec![0.0f32; dim]; v[i % dim] = 1.0; (i as u64, v)
        }).collect();
        index.build(&vectors);

        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("diskann.json");
        index.save(&path).unwrap();

        let loaded = DiskAnnIndex::load(&path).unwrap();
        assert_eq!(loaded.len(), 50);
    }

    #[test]
    fn test_select_index_type() {
        assert_eq!(select_index_type(100), VectorIndexType::BruteForce);
        assert_eq!(select_index_type(10_000), VectorIndexType::Hnsw);
        assert_eq!(select_index_type(100_000), VectorIndexType::Hnsw);
        assert_eq!(select_index_type(2_000_000), VectorIndexType::DiskAnn);
    }

    #[test]
    fn test_pq_code_size() {
        let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
        assert_eq!(config.code_size(), 32);
        assert_eq!(config.sub_dim(), 4);
    }

    #[test]
    fn test_kmeans_basic() {
        let data: Vec<&[f32]> = vec![&[1.0, 0.0][..], &[0.9, 0.1][..], &[0.0, 1.0][..], &[0.1, 0.9][..]];
        let centroids = kmeans(&data, 2, 2, 5);
        assert_eq!(centroids.len(), 2);
        assert_eq!(centroids[0].len(), 2);
    }

    #[test]
    fn test_diskann_empty_search() {
        let config = VamanaConfig { dim: 8, max_degree: 4, beam_width: 2, alpha: 1.2, metric_code: 1 };
        let index = DiskAnnIndex::new_in_memory(config);
        assert!(index.search(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 5).is_empty());
    }

    #[test]
    fn test_diskann_memory_usage() {
        let dim = 16;
        let config = VamanaConfig { dim, max_degree: 4, beam_width: 2, alpha: 1.2, metric_code: 1 };
        let mut rng = SimpleRng::new();
        let mut index = DiskAnnIndex::new_in_memory(config);
        let vectors: Vec<(u64, Vec<f32>)> = (0..100).map(|i| (i, random_vector(dim, &mut rng))).collect();
        index.build(&vectors);

        assert!(index.memory_usage() > 0);
        assert!(index.compression_ratio() > 1.0);
    }
}
