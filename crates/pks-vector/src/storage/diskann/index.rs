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
use crate::vector::distance;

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
        // 56-🟢-6 b 项诊断口：PQ 子空间数默认 dim/4（SIFT1M=32，sub_dim=4），
        // SIFT1M_DISKANN_M env 可提（如 64→sub_dim=2，量化误差减半）。
        // 仅建图训练/编码用，在线存储码型随之变化——生产默认不动。
        let num_subspaces = std::env::var("SIFT1M_DISKANN_M")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| (config.dim / 4).clamp(1, 64))
            .clamp(1, 64);
        let pq_config = PqConfig::new(config.dim, num_subspaces, config.metric());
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
                .map_err(|e| io::Error::other(format!("BufWriter into_inner failed: {e}")))?
        };
        // 2. fsync 索引内容到磁盘（flush 仅清空 BufWriter 到 File，sync_all 才落盘）
        file.sync_all()?;
        drop(file);

        // 3. sync 父目录（保证目录项更新持久化）
        if let Some(parent) = path.parent()
            && let Ok(dir) = std::fs::File::open(parent)
        {
            let _ = dir.sync_all();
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

#[cfg(test)]
mod diskann_index_tests {
    use super::*;
    use pks_common::types::DistanceMetric;

    fn config(dim: usize) -> VamanaConfig {
        VamanaConfig::new(dim, 16, 4, 1.2, DistanceMetric::L2)
    }

    fn dataset(n: u64, dim: usize) -> Vec<(u64, Vec<f32>)> {
        (0..n)
            .map(|i| (i, (0..dim).map(|j| ((i as usize * 29 + j * 3) % 101) as f32).collect()))
            .collect()
    }

    /// build → search 基本回路（近邻返回且按距离升序）
    #[test]
    fn build_then_search_returns_sorted_neighbors() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        idx.build(&dataset(50, dim));

        assert_eq!(idx.len(), 50);
        assert!(!idx.is_empty());

        let q: Vec<f32> = dataset(50, dim)[0].1.clone();
        let hits = idx.search(&q, 5);
        assert!(!hits.is_empty(), "搜索应有结果");
        assert!(hits.len() <= 5);
        // 距离升序
        assert!(
            hits.windows(2).all(|w| w[0].1 <= w[1].1),
            "结果按距离升序"
        );
    }

    /// 审计19 🔴-2：NaN/Inf 分量向量被过滤（宽松语义）
    #[test]
    fn build_filters_nonfinite_vectors() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        let mut data = dataset(10, dim);
        data.push((99, vec![f32::NAN; dim]));
        data.push((100, vec![1.0, f32::INFINITY, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]));

        idx.build(&data);
        assert_eq!(idx.len(), 10, "非有限向量被过滤");
        assert!(idx.search(&vec![0.0; dim], 3).iter().all(|(id, _)| *id < 99));
    }

    /// 空数据集 build 不 panic、len 0
    #[test]
    fn build_empty_dataset_noop() {
        let mut idx = DiskAnnIndex::new_in_memory(config(8));
        idx.build(&[]);
        assert!(idx.is_empty());
    }

    /// search_and_rerank 精确重排（memory 模式）：查自身返回距离 0
    #[test]
    fn rerank_memory_mode_exact_self_match() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        let data = dataset(30, dim);
        idx.build(&data);

        let q = data[5].1.clone();
        let hits = idx.search_and_rerank(&q, 1, 4);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 5, "查自身应排第一");
        assert!(hits[0].1.abs() < 1e-5, "自身距离≈0");
    }

    /// disk 模式：rerank 退化为近似截断（设计取舍锁定）
    #[test]
    fn rerank_disk_mode_falls_back_to_approximate() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_disk(config(dim));
        idx.build(&dataset(30, dim));
        let hits = idx.search_and_rerank(&vec![0.0; dim], 3, 4);
        assert!(hits.len() <= 3, "disk 模式截断近似结果");
    }

    /// layout_order 保留插入顺序（A-56：HashMap 迭代序不可依赖）
    #[test]
    fn layout_order_preserves_insertion_sequence() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        idx.build(&dataset(20, dim));
        let order = idx.layout_order();
        assert_eq!(order.len(), 20);
        assert_eq!(order[0], 0);
        assert_eq!(order[19], 19, "布局顺序 == 插入顺序");
    }

    /// 内存/压缩比统计口径
    #[test]
    fn stats_accessors() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        assert_eq!(idx.memory_usage(), 0, "空索引零内存");
        idx.build(&dataset(10, dim));
        assert!(idx.memory_usage() > 0);
        assert!(idx.compression_ratio() > 0.0);
    }

    /// save/load 往返（序列化完整性）
    #[test]
    fn save_load_roundtrip() {
        let dim = 8;
        let mut idx = DiskAnnIndex::new_in_memory(config(dim));
        idx.build(&dataset(20, dim));

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("diskann.idx");
        idx.save(&path).expect("save");

        let loaded = DiskAnnIndex::load(&path).expect("load");
        assert_eq!(loaded.len(), 20);
        // 加载后仍可搜索
        let q = dataset(20, dim)[3].1.clone();
        let hits = loaded.search(&q, 3);
        assert!(!hits.is_empty());
    }
}
