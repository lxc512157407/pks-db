/// 向量存储管理器
///
/// 高层封装，提供：
/// - 向量的插入、搜索、删除
/// - 元数据管理（如 JSON 标签）
/// - GPU/CPU 暴力搜索（用于小数据集全扫或 HNSW 构建）
use std::collections::HashMap;

use super::hnsw::{HnswConfig, HnswIndex, VectorId};

/// 向量搜索结果
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 向量存储管理器
pub struct VectorStore {
    index: HnswIndex,
    metadata: HashMap<VectorId, String>,
}

impl VectorStore {
    /// 创建新的向量存储
    pub fn new(dim: usize) -> Self {
        Self {
            index: HnswIndex::new(HnswConfig { dim, ..Default::default() }),
            metadata: HashMap::new(),
        }
    }

    /// 使用自定义配置创建
    pub fn with_config(config: HnswConfig) -> Self {
        Self {
            index: HnswIndex::new(config),
            metadata: HashMap::new(),
        }
    }

    /// 插入向量（可选元数据）
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, meta: Option<String>) {
        if let Some(m) = meta { self.metadata.insert(id, m); }
        self.index.insert(id, vector);
    }

    /// 向量搜索 top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.index.search(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// GPU/CPU 批量暴力搜索 — 一个 query 对所有向量计算距离
    /// 适合：小数据集全扫、HNSW 构建时的候选距离计算
    /// GPU 模式：10K+ 向量时自动启用，PCIe 开销被摊薄
    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let dim = self.index.config.dim;
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in self.index.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() { return vec![]; }

        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);

        let mut pairs: Vec<(usize, f32)> = distances.into_iter().enumerate().collect();
        pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        pairs.truncate(k);
        pairs.into_iter().map(|(i, dist)| SearchResult { id: all_ids[i], score: dist }).collect()
    }

    /// 删除向量
    pub fn remove(&mut self, id: VectorId) -> bool {
        self.metadata.remove(&id);
        self.index.remove(id)
    }

    pub fn len(&self) -> usize { self.index.len() }
    pub fn is_empty(&self) -> bool { self.index.is_empty() }

    /// 获取向量的元数据
    pub fn get_metadata(&self, id: VectorId) -> Option<&str> {
        self.metadata.get(&id).map(|s| s.as_str())
    }
}
