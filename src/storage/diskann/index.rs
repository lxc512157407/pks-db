//! 实现成熟度: [Partial]
//!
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

use super::pq::{PqCodec, PqConfig};
use super::vamana::{VamanaConfig, VamanaGraph};
use crate::storage::vector::distance;

// ========================================================================
// DiskANN Index
// ========================================================================

#[derive(Debug, Serialize, Deserialize)]
pub struct DiskAnnIndex {
    pub(crate) graph: VamanaGraph,
    pub(crate) vectors: HashMap<u64, Vec<f32>>,
    pub(crate) config: VamanaConfig,
    keep_vectors_in_memory: bool,
    /// A-56: 按 AlayaLaser BFS 深度排序的向量 ID 顺序
    /// HashMap 迭代顺序与插入顺序无关，必须用独立 Vec 保存真正的布局顺序
    pub(crate) layout_order: Vec<u64>,
}

impl DiskAnnIndex {
    /// Create in-memory DiskANN index
    pub fn new_in_memory(config: VamanaConfig) -> Self {
        let pq_config = PqConfig::new(config.dim, (config.dim / 4).clamp(1, 64), config.metric());
        let pq_codec = PqCodec::new(pq_config);
        DiskAnnIndex {
            graph: VamanaGraph::new(config.clone(), pq_codec),
            vectors: HashMap::new(),
            config,
            keep_vectors_in_memory: true,
            layout_order: Vec::new(),
        }
    }

    /// Create disk-mode DiskANN index (raw vectors not in memory)
    pub fn new_disk(config: VamanaConfig) -> Self {
        let num_subspaces = (config.dim / 4).clamp(1, 64);
        let pq_config = PqConfig::new(config.dim, num_subspaces, config.metric());
        let pq_codec = PqCodec::new(pq_config);
        DiskAnnIndex {
            graph: VamanaGraph::new(config.clone(), pq_codec),
            vectors: HashMap::new(),
            config,
            keep_vectors_in_memory: false,
            layout_order: Vec::new(),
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

    /// SSD-aware 批量预取搜索（Turbocharging Vector DB — VLDB 2025）
    ///
    /// 核心优化：搜索时收集所有待访问的邻居 ID → 批量预取向量
    /// 减少磁盘 I/O 次数，提高缓存命中率
    pub fn search_with_prefetch(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        // 阶段 1：PQ 近似搜索，收集候选 ID
        let candidates = self.graph.search(query, k * 4);

        if !self.keep_vectors_in_memory {
            return {
                let mut result = candidates;
                result.truncate(k);
                result
            };
        }

        // 阶段 2：批量预取向量（模拟 io_uring 批量 I/O）
        // 在实际磁盘场景中，这里会将所有候选 ID 的向量一次性读取
        let prefetched: Vec<(u64, &Vec<f32>)> = candidates
            .iter()
            .filter_map(|(id, _)| self.vectors.get(id).map(|v| (*id, v)))
            .collect();

        // 阶段 3：精确距离计算 + 排序
        let mut results: Vec<(u64, f32)> = prefetched
            .iter()
            .map(|(id, vec)| (*id, distance(query, vec, self.config.metric())))
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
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
        serde_json::to_writer(writer, self).map_err(io::Error::other)
    }

    /// Load index from file
    pub fn load(path: &Path) -> io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let reader = std::io::BufReader::new(file);
        serde_json::from_reader(reader).map_err(io::Error::other)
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

/// AlayaLaser 布局优化统计
#[derive(Debug, Clone)]
pub struct AlayaLayoutStats {
    /// 重排序的节点数
    pub nodes_reordered: usize,
    /// 优化的 SSD 页面数
    pub pages_optimized: usize,
    /// 估计的延迟改善比例（0.0-1.0）
    pub estimated_latency_improvement: f64,
}
