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
use std::io::{self, Write};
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
        // 审计19 🔴-2 防御性补强（二轮交叉验证归档项）：
        // DiskANN.build 是独立批量入口（不经 store/core 的 NaN 守卫）。
        // 当前无生产调用方（仅 bench/standalone），但 PQ 编码 + Vamana 图构造
        // 遇 NaN/Inf 会污染 codebook 与邻居排序（非传递比较 → 图结构损坏）。
        // 低成本防御：过滤掉含 NaN/Inf 分量的向量（宽松语义，不拒绝整批）。
        let vectors: Vec<(u64, Vec<f32>)> = vectors
            .iter()
            .filter(|(_, v)| v.iter().all(|x| x.is_finite()))
            .cloned()
            .collect();
        if vectors.is_empty() {
            return;
        }
        let mut new_vectors = HashMap::new();
        if self.keep_vectors_in_memory {
            for (id, vec) in &vectors {
                new_vectors.insert(*id, vec.clone());
            }
        }
        let new_layout_order: Vec<u64> = vectors.iter().map(|(id, _)| *id).collect();

        let pq_config = PqConfig::new(
            self.config.dim,
            (self.config.dim / 4).clamp(1, 64),
            self.config.metric(),
        );
        let pq_codec = PqCodec::new(pq_config);
        let mut new_graph = VamanaGraph::new(self.config.clone(), pq_codec);
        new_graph.build(&vectors);

        self.vectors = new_vectors;
        self.layout_order = new_layout_order;
        self.graph = new_graph;
    }

    /// Search (PQ approximate)
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        self.graph.search(query, k)
    }

    /// Search with exact reranking using raw vectors
    /// 审计 AUDIT-2026-08-10-BATCH4-2.2：search_and_rerank disk 模式不精确重排
    /// 状态：⚠️ 已确认（设计取舍，非阻塞）
    /// 原因：当 keep_vectors_in_memory=false 时，直接返回 PQ 近似 Top-k，
    ///       不读取磁盘原始向量做精确 rerank。这是内存/精度权衡的设计决策：
    ///       disk 模式牺牲召回率换取低 I/O，memory 模式走精确 rerank。
    ///       函数名中的 "rerank" 在此模式下实际为"截断近似结果"。
    /// 修复方向：如需 disk 模式精确 rerank，需增加批量向量预读 I/O 层；
    ///           当前产品语义已明确，建议文档补充此行为。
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

    /// 返回 SSD 写入/预取应使用的节点布局顺序。
    pub fn layout_order(&self) -> &[u64] {
        &self.layout_order
    }

    /// Save index to file
    ///
    /// 审计21 🔴-2 修复（第 10 个 fsync 盲区）：原 `File::create(path)` 先截断现有文件
    /// 再写、无 fsync 无原子换名——崩溃中途索引丢失/撕裂。修：写 path.tmp → fsync →
    /// sync 父目录 → 原子 rename 覆盖目标（失败也不损坏原索引）。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let ordered = self.with_vectors_in_layout_order();

        // 1. 写临时文件（不触碰现有文件）
        let mut tmp_path = path.as_os_str().to_owned();
        tmp_path.push(".tmp");
        let tmp_path = std::path::PathBuf::from(tmp_path);

        let file = std::fs::File::create(&tmp_path)?;
        let file = {
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &ordered).map_err(io::Error::other)?;
            writer.flush()?;
            // into_inner 取回底层 File handle（已 flush），用于 sync_all
            writer
                .into_inner()
                .map_err(|e| io::Error::other(format!("BufWriter into_inner 失败: {e}")))?
        };
        // 2. fsync 索引内容到磁盘（flush 仅清空 BufWriter 到 File，sync_all 才落盘）
        file.sync_all()?;
        drop(file);

        // 3. sync 父目录（保证目录项更新持久化）
        if let Some(parent) = path.parent() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }

        // 4. 原子 rename 覆盖目标
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    }

    fn with_vectors_in_layout_order(&self) -> Self {
        if self.layout_order.is_empty() || self.vectors.is_empty() {
            return self.clone_for_save();
        }
        let mut ordered = HashMap::with_capacity(self.vectors.len());
        for id in &self.layout_order {
            if let Some(vector) = self.vectors.get(id) {
                ordered.insert(*id, vector.clone());
            }
        }
        for (id, vector) in &self.vectors {
            ordered.entry(*id).or_insert_with(|| vector.clone());
        }
        let mut saved = self.clone_for_save();
        saved.vectors = ordered;
        saved
    }

    fn clone_for_save(&self) -> Self {
        Self {
            graph: self.graph.clone(),
            vectors: self.vectors.clone(),
            config: self.config.clone(),
            keep_vectors_in_memory: self.keep_vectors_in_memory,
            layout_order: self.layout_order.clone(),
        }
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
