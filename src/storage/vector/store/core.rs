//! VectorStore 主结构体及核心方法
//!
//! 向量存储管理器的高层封装，提供向量的插入、删除、维度校验等核心操作。

use std::collections::HashMap;

use super::super::engine_router::{EngineType, RouterConfig, VectorEngineRouter};
use super::super::hnsw::{HnswConfig, VectorId};
use super::super::meta_codec;

/// 向量搜索结果
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: VectorId,
    pub score: f32,
}

/// 向量存储管理器（多引擎版本）
pub struct VectorStore {
    /// 多引擎路由器
    pub(crate) router: VectorEngineRouter,
    /// 二进制 KV 元数据：id → 连续 KV 条目
    pub(crate) metadata: HashMap<VectorId, Vec<u8>>,
    /// 混合搜索优化器（MicroNN SIGMOD 2025）
    pub(crate) hybrid_optimizer: super::super::hybrid_optimizer::HybridSearchOptimizer,
    /// PDX 维度垂直存储（SIGMOD 2025）
    pub(crate) pdx_store: Option<super::super::pdx_layout::PdxStore>,
    /// TurboQuant 量化器（ICLR 2026, Google）
    pub(crate) turbo_quantizer: Option<super::super::turbo_quant::TurboQuantizer>,
    /// 量化码缓存：id → (codes, norm)
    pub(crate) quant_codes: HashMap<u64, (Vec<u8>, f32)>,
    /// 集成学习型布隆过滤器（ICML 2025）
    pub(crate) bloom_filter: Option<super::super::ensemble_bloom::EnsembleLearnedBloomFilter>,
    /// SmartCache 上下文感知缓存（NeurIPS 2025）
    pub(crate) smart_cache: super::super::semantic_cache::SmartCacheManager,
    /// vCache 动态阈值管理（Berkeley）
    pub(crate) vcache_threshold: super::super::semantic_cache::VCacheThresholdManager,
    /// GustANN GPU+SSD 协同搜索调度器（SIGMOD 2025, 清华）
    pub(crate) gust_scheduler: super::super::turbo_quant::GustAnnScheduler,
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
            hybrid_optimizer: super::super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
            smart_cache: super::super::semantic_cache::SmartCacheManager::new(),
            vcache_threshold: super::super::semantic_cache::VCacheThresholdManager::new(),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
        }
    }

    /// 使用自定义路由器配置创建
    pub fn with_router_config(config: RouterConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(config),
            metadata: HashMap::new(),
            hybrid_optimizer: super::super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
            smart_cache: super::super::semantic_cache::SmartCacheManager::new(),
            vcache_threshold: super::super::semantic_cache::VCacheThresholdManager::new(),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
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
            hybrid_optimizer: super::super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
            smart_cache: super::super::semantic_cache::SmartCacheManager::new(),
            vcache_threshold: super::super::semantic_cache::VCacheThresholdManager::new(),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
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
        // PDX: 维度垂直存储
        if let Some(ref mut pdx) = self.pdx_store {
            pdx.insert_batch(&[(id, vector.clone())]);
        }
        // TurboQuant: 量化压缩
        if let Some(ref tq) = self.turbo_quantizer {
            let (codes, norm) = tq.quantize(&vector);
            self.quant_codes.insert(id, (codes, norm));
        }
        // Ensemble LBF: 布隆过滤器
        if let Some(ref mut bf) = self.bloom_filter {
            let dim = vector.len();
            let features: Vec<f32> = vec![
                id as f32,
                dim as f32,
                vector.iter().sum::<f32>() / dim as f32,
                vector.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            bf.insert(&features);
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

    /// 启用 TurboQuant 向量量化（ICLR 2026, Google）
    ///
    /// 启用后，insert 时自动量化压缩，search 时支持非对称距离计算。
    pub fn enable_turbo_quant(&mut self) {
        if self.turbo_quantizer.is_none() {
            self.turbo_quantizer = Some(super::super::turbo_quant::TurboQuantizer::new(self.dim()));
        }
    }

    /// 启用 PDX 维度垂直存储（SIGMOD 2025）
    ///
    /// 启用后，insert 时自动写入维度垂直布局，search 时支持 BOND 精确剪枝。
    pub fn enable_pdx(&mut self) {
        if self.pdx_store.is_none() {
            self.pdx_store = Some(super::super::pdx_layout::PdxStore::new(self.dim()));
        }
    }
}
