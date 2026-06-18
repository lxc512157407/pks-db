//! VectorStore 主结构体及核心方法
//!
//! 向量存储管理器的高层封装，提供向量的插入、删除、维度校验等核心操作。

use std::collections::{HashMap, VecDeque};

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
    /// 语义缓存优化器（RL 检索参数 + 缓存复用）
    pub(crate) semantic_cache_optimizer: super::super::semantic_cache::SemanticCacheOptimizer,
    /// GustANN GPU+SSD 协同搜索调度器（SIGMOD 2025, 清华）
    /// 注意：当前 batch_search 未走分区调度（router 层无 per-partition 执行路径），
    /// 字段保留供未来 router 重构后接入。详见 FIX_PLAN_CROSS_VALIDATION.md F1。
    #[allow(dead_code)]
    pub(crate) gust_scheduler: super::super::turbo_quant::GustAnnScheduler,
    /// 自学习引擎（ESTune + λ-Tune + MAML 等统一管理）
    pub(crate) self_learning: super::super::self_learning::SelfLearningEngine,
    /// 向量级 RBAC 权限控制（HONEYBEE, SIGMOD 2025）
    pub(crate) rbac: Option<super::super::rbac::VectorRbac>,
    /// GPTuner 索引参数优化器（VLDB 2026）
    pub(crate) gptuner: Option<super::super::gptuner::GPTuner>,
    /// 向量水印（版权保护）
    pub(crate) watermark: Option<super::super::watermark::VectorWatermark>,
    /// 图+向量融合索引（TigerVector VLDB 2025）
    pub(crate) graph_vector: Option<super::super::graph_vector::GraphVectorIndex>,
    /// IVF² 属性融合索引（ICML 2025）
    pub(crate) ivf2: Option<super::super::ivf2::Ivf2Index>,
    /// SVFusion CPU-GPU 协同引擎（VLDB 2025）
    pub(crate) svfusion: Option<super::super::svfusion::SVFusionEngine>,

    // A1: 运行时负载追踪
    /// 最近一次搜索时间（用于 QPS 估算）
    search_timestamps: Vec<std::time::Instant>,
    /// 自上次计算后的搜索次数
    search_count_since_qps: u64,
    /// 缓存的 QPS 估算值
    cached_qps: f32,
    /// 最近搜索中带过滤条件的比例计数
    filtered_search_count: u64,
    total_search_count: u64,

    // A24: 布隆过滤器训练用的真实查询特征历史（FIFO 队列，固定容量 32）
    pub(crate) recent_query_features: VecDeque<Vec<f32>>,

    // A15: 搜索延迟滑动窗口（用于 GPTuner DatasetProfile 运行时估算）
    pub(crate) recent_latencies_us: Vec<u64>,
    /// 最近插入时间戳，用于估算数据增长速率
    insert_timestamps: Vec<std::time::Instant>,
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
            semantic_cache_optimizer: super::super::semantic_cache::SemanticCacheOptimizer::new(
                super::super::semantic_cache::SemanticCacheConfig::default(),
            ),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
            self_learning: super::super::self_learning::SelfLearningEngine::new(),
            rbac: None,
            gptuner: None,
            watermark: None,
            graph_vector: None,
            ivf2: None,
            svfusion: None,
            // A1: 运行时追踪
            search_timestamps: Vec::with_capacity(64),
            search_count_since_qps: 0,
            cached_qps: 100.0,
            filtered_search_count: 0,
            total_search_count: 0,
            recent_query_features: VecDeque::with_capacity(32),
            recent_latencies_us: Vec::with_capacity(64),
            insert_timestamps: Vec::with_capacity(64),
        }
    }

    /// 创建向量存储并自动激活可用优化功能
    ///
    /// 激活：Bloom Filter 预筛、TurboQuant 3-bit量化、PDX 维度垂直存储
    /// 不激活：RBAC（需用户配置权限）、GNN-RAG（需 GraphRAG 引擎）
    pub fn new_featured(dim: usize) -> Self {
        let mut store = Self::new(dim);
        store.enable_bloom_filter();
        store.enable_turbo_quant();
        store.enable_pdx();
        store.enable_gptuner();
        store.enable_graph_vector();
        store.enable_ivf2();
        store.enable_svfusion();
        store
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
            semantic_cache_optimizer: super::super::semantic_cache::SemanticCacheOptimizer::new(
                super::super::semantic_cache::SemanticCacheConfig::default(),
            ),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
            self_learning: super::super::self_learning::SelfLearningEngine::new(),
            rbac: None,
            gptuner: None,
            watermark: None,
            graph_vector: None,
            ivf2: None,
            svfusion: None,
            // A1: 运行时追踪
            search_timestamps: Vec::with_capacity(64),
            search_count_since_qps: 0,
            cached_qps: 100.0,
            filtered_search_count: 0,
            total_search_count: 0,
            recent_query_features: VecDeque::with_capacity(32),
            recent_latencies_us: Vec::with_capacity(64),
            insert_timestamps: Vec::with_capacity(64),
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
            semantic_cache_optimizer: super::super::semantic_cache::SemanticCacheOptimizer::new(
                super::super::semantic_cache::SemanticCacheConfig::default(),
            ),
            gust_scheduler: super::super::turbo_quant::GustAnnScheduler::default(),
            self_learning: super::super::self_learning::SelfLearningEngine::new(),
            rbac: None,
            gptuner: None,
            watermark: None,
            graph_vector: None,
            ivf2: None,
            svfusion: None,
            // A1: 运行时追踪
            search_timestamps: Vec::with_capacity(64),
            search_count_since_qps: 0,
            cached_qps: 100.0,
            filtered_search_count: 0,
            total_search_count: 0,
            recent_query_features: VecDeque::with_capacity(32),
            recent_latencies_us: Vec::with_capacity(64),
            insert_timestamps: Vec::with_capacity(64),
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
                0.0,
                dim as f32,
                vector.iter().sum::<f32>() / dim as f32,
                vector.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            bf.insert(&features);
        }
        // IVF² / SVFusion: 同步插入
        if let Some(ref mut ivf2) = self.ivf2 {
            ivf2.insert(id, vector.clone(), std::collections::HashMap::new());
        }
        if let Some(ref mut svf) = self.svfusion {
            svf.insert(id, vector.clone());
        }
        self.router.insert(id, vector);
        self.record_insert_event();

        // A34: 向量水印嵌入 — 启用水印后在插入路径中刷新水印（版权保护）
        if self.watermark.is_some() {
            if let Ok(bits) = self.embed_watermark(super::features::WATERMARK_PAYLOAD) {
                tracing::debug!(vector_id = id, watermark_bits = bits, "A34: 向量水印已嵌入");
            }
        }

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
        self.record_insert_event();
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

    // ── A1: 运行时负载追踪 ──

    /// A1: 记录一次搜索（由 search() 调用）
    pub(crate) fn record_search(&mut self, has_filter: bool) {
        let now = std::time::Instant::now();
        let cutoff = now - std::time::Duration::from_secs(60);
        self.search_timestamps.retain(|t| *t > cutoff);
        self.search_timestamps.push(now);
        self.search_count_since_qps += 1;
        self.total_search_count += 1;
        if has_filter {
            self.filtered_search_count += 1;
        }
        if self.search_count_since_qps >= 10 {
            self.update_qps_cache();
        }
    }

    /// A1: 基于最近搜索时间戳估算 QPS
    fn update_qps_cache(&mut self) {
        self.search_count_since_qps = 0;
        if self.search_timestamps.len() < 2 {
            self.cached_qps = 100.0;
            return;
        }
        let now = std::time::Instant::now();
        let duration = now.duration_since(self.search_timestamps[0]);
        let secs = duration.as_secs_f32().max(0.001);
        let qps = self.search_timestamps.len() as f32 / secs;
        self.cached_qps = self.cached_qps * 0.3 + qps * 0.7;
    }

    /// A1: 估算当前 QPS（由 search() 用于 WorkloadProfile）
    pub(crate) fn estimated_qps(&self) -> f32 {
        self.cached_qps.max(1.0)
    }

    /// A1: 获取最近搜索中的过滤比例
    pub(crate) fn recent_filter_ratio(&self) -> f32 {
        if self.total_search_count == 0 {
            return 0.5;
        }
        self.filtered_search_count as f32 / self.total_search_count as f32
    }

    /// A15: 获取最近搜索的平均延迟（微秒），用于 GPTuner DatasetProfile 运行时估算
    pub(crate) fn avg_query_latency_us(&self) -> f32 {
        if self.recent_latencies_us.is_empty() {
            return 500.0; // 无历史数据时的默认估计值
        }
        let sum: u64 = self.recent_latencies_us.iter().sum();
        sum as f32 / self.recent_latencies_us.len() as f32
    }

    /// A15: 记录搜索延迟样本，避免 GPTuner 长期使用默认延迟
    pub(crate) fn record_query_latency(&mut self, latency_us: u64) {
        if self.recent_latencies_us.len() >= 64 {
            self.recent_latencies_us.remove(0);
        }
        self.recent_latencies_us.push(latency_us);
    }

    /// A15: 估算内存占用（MB），基于向量数量和维度粗略计算
    pub(crate) fn estimated_memory_mb(&self) -> f32 {
        let bytes = self.len() * self.dim() * 4; // f32 = 4 bytes
        (bytes as f32 / 1024.0 / 1024.0).max(1.0)
    }

    /// A15: 记录插入事件，用于 GPTuner 数据增长速率估算
    fn record_insert_event(&mut self) {
        let now = std::time::Instant::now();
        let cutoff = now - std::time::Duration::from_secs(86_400);
        self.insert_timestamps.retain(|t| *t > cutoff);
        self.insert_timestamps.push(now);
    }

    /// A15: 根据最近插入事件估算增长速率（向量/天）
    pub(crate) fn estimated_growth_rate(&self) -> usize {
        self.insert_timestamps.len()
    }

    /// 手动切换到指定引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        self.router.set_engine(engine);
    }
}
