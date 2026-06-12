/// 向量存储管理器
///
/// 高层封装，提供：
/// - 向量的插入、搜索、删除（维度校验）
/// - 元数据管理（二进制 KV，接口层 JSON 转换）
/// - 元数据过滤搜索（二进制匹配，无需 JSON 解析）
/// - 范围搜索、近重复检测
/// - **多引擎自动路由**（HNSW ↔ IVF-PQ ↔ GPU）
use std::collections::HashMap;

use super::engine_router::{EngineType, RouterConfig, VectorEngineRouter};
use super::hnsw::{HnswConfig, VectorId};
use super::meta_codec;

/// 向量搜索结果
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 向量存储管理器（多引擎版本）
pub struct VectorStore {
    /// 多引擎路由器
    router: VectorEngineRouter,
    /// 二进制 KV 元数据：id → 连续 KV 条目
    metadata: HashMap<VectorId, Vec<u8>>,
}

impl VectorStore {
    /// 创建新的向量存储（默认 HNSW，自动路由到 IVF-PQ）
    pub fn new(dim: usize) -> Self {
        Self {
            router: VectorEngineRouter::new(RouterConfig {
                dim,
                ..Default::default()
            }),
            metadata: HashMap::new(),
        }
    }

    /// 使用自定义路由器配置创建
    pub fn with_router_config(config: RouterConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(config),
            metadata: HashMap::new(),
        }
    }

    /// 使用 HNSW 配置创建（兼容旧 API）
    pub fn with_config(config: HnswConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(RouterConfig {
                dim: config.dim,
                metric: config.metric,
                hnsw_config: config,
                ..Default::default()
            }),
            metadata: HashMap::new(),
        }
    }

    /// 插入向量（可选元数据 JSON 字符串）
    ///
    /// 返回 false 表示维度不匹配
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, meta: Option<String>) -> bool {
        if vector.len() != self.dim() {
            return false;
        }
        if let Some(m) = meta {
            if let Some(binary) = meta_codec::encode_meta_from_json(&m) {
                self.metadata.insert(id, binary);
            }
        }
        self.router.insert(id, vector);
        true
    }

    /// 插入向量（直接使用二进制元数据，用于恢复）
    pub fn insert_raw_meta(
        &mut self,
        id: VectorId,
        vector: Vec<f32>,
        meta_bytes: Option<Vec<u8>>,
    ) -> bool {
        if vector.len() != self.dim() {
            return false;
        }
        if let Some(b) = meta_bytes {
            self.metadata.insert(id, b);
        }
        self.router.insert(id, vector);
        true
    }

    /// 向量搜索 top-K（自动选择最优引擎）
    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 批量搜索（超阈值自动 GPU）
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<SearchResult>> {
        self.router
            .batch_search(queries, k)
            .into_iter()
            .map(|results| {
                results
                    .into_iter()
                    .map(|(id, score)| SearchResult { id, score })
                    .collect()
            })
            .collect()
    }

    /// 带元数据过滤的向量搜索（over-fetch + 二进制 KV 匹配）
    pub fn search_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
        expansion: usize,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let candidates = self.search(query, k * expansion.max(1));
        let mut results = Vec::with_capacity(k);
        for r in candidates {
            let meta_bytes = self
                .metadata
                .get(&r.id)
                .map(|b| b.as_slice())
                .unwrap_or(&[]);
            if filter(r.id, meta_bytes) {
                results.push(r);
                if results.len() >= k {
                    break;
                }
            }
        }
        results
    }

    /// 范围搜索（epsilon search）
    pub fn search_radius(&self, query: &[f32], radius: f32) -> Vec<SearchResult> {
        self.router
            .search(query, self.router.get_hnsw().config.ef_search)
            .into_iter()
            .filter(|(_, dist)| *dist <= radius)
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 近重复检测（返回最近的重复向量 ID 和距离）
    pub fn find_near_duplicate(&self, query: &[f32], threshold: f32) -> Option<(VectorId, f32)> {
        self.search(query, 1).first().and_then(|r| {
            if r.score <= threshold {
                Some((r.id, r.score))
            } else {
                None
            }
        })
    }

    /// GPU/CPU 批量暴力搜索
    pub fn search_bruteforce(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let hnsw = self.router.get_hnsw();
        let dim = hnsw.config.dim;
        let mut all_ids = Vec::new();
        let mut all_vectors = Vec::new();
        for node in hnsw.nodes.iter().flatten() {
            all_ids.push(node.id);
            all_vectors.extend_from_slice(&node.vector);
        }
        if all_ids.is_empty() {
            return vec![];
        }
        let distances = crate::storage::gpu::batch_distance(query, &all_vectors, dim);
        let mut pairs: Vec<(usize, f32)> = distances.into_iter().enumerate().collect();
        pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        pairs.truncate(k);
        pairs
            .into_iter()
            .map(|(i, dist)| SearchResult {
                id: all_ids[i],
                score: dist,
            })
            .collect()
    }

    /// 删除向量
    pub fn remove(&mut self, id: VectorId) -> bool {
        self.metadata.remove(&id);
        self.router.remove(id)
    }

    pub fn len(&self) -> usize {
        self.router.len()
    }

    pub fn is_empty(&self) -> bool {
        self.router.is_empty()
    }

    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.router.snapshot()
    }

    pub fn dim(&self) -> usize {
        self.router.dim()
    }

    /// 获取当前使用的引擎类型
    pub fn engine_type(&self) -> EngineType {
        self.router.current_engine()
    }

    pub fn config(&self) -> &HnswConfig {
        &self.router.get_hnsw().config
    }

    pub fn compact(&mut self) -> f64 {
        self.router.compact()
    }

    /// 手动切换到指定引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        self.router.set_engine(engine);
    }

    /// 获取元数据（二进制 → JSON，接口层使用）
    pub fn get_metadata(&self, id: VectorId) -> Option<String> {
        self.metadata
            .get(&id)
            .map(|b| meta_codec::decode_meta_to_json(b))
    }

    /// 获取元数据原始二进制引用（内部过滤/持久化使用）
    pub fn get_metadata_raw(&self, id: VectorId) -> Option<&[u8]> {
        self.metadata.get(&id).map(|b| b.as_slice())
    }
}

/// 公开二进制查找函数供 executor 使用
pub fn meta_lookup<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    meta_codec::meta_get_value(data, key)
}
