// DiskANN Index - High-level Manager
//
// Provides in-memory and disk-mode DiskANN index with:
// - PQ approximate search
// - Exact reranking using raw vectors
// - Serialization (save/load)
// - Adaptive index type selection

use std::collections::HashMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::pq::{PqConfig, PqCodec};
use super::vamana::{VamanaConfig, VamanaGraph};
use crate::storage::vector::{distance, DistanceMetric};

// ========================================================================
// DiskANN Index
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
        let pq_config = PqConfig::new(
            config.dim,
            (config.dim / 4).max(1).min(64),
            config.metric(),
        );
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
    pub fn search_and_rerank(
        &self,
        query: &[f32],
        k: usize,
        over_sample: usize,
    ) -> Vec<(u64, f32)> {
        let candidates = self.graph.search(query, k * over_sample);

        if self.keep_vectors_in_memory {
            let mut precise: Vec<(u64, f32)> = candidates
                .iter()
                .filter_map(|(id, _)| {
                    self.vectors
                        .get(id)
                        .map(|v| (*id, distance(query, v, self.config.metric())))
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

    pub fn len(&self) -> usize {
        self.graph.len()
    }
    pub fn is_empty(&self) -> bool {
        self.graph.is_empty()
    }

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
