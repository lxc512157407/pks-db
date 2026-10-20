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
    pub router: VectorEngineRouter,
    /// 二进制 KV 元数据：id → 连续 KV 条目
    pub metadata: HashMap<VectorId, Vec<u8>>,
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
    /// 🟠-18.55: 水印嵌入幂等锁——仅首次 insert 时嵌入一次。
    /// 反复嵌入会漂移 parity 载体并覆写 original_neighbor_pairs，导致 verify 断裂。
    pub(crate) watermark_embedded: bool,
    /// 图+向量融合索引（TigerVector VLDB 2025）
    pub(crate) graph_vector: Option<super::super::graph_vector::GraphVectorIndex>,
    /// IVF² 属性融合索引（ICML 2025）
    pub(crate) ivf2: Option<super::super::ivf2::Ivf2Index>,
    /// SVFusion CPU-GPU 协同引擎（VLDB 2025）
    pub(crate) svfusion: Option<super::super::svfusion::SVFusionEngine>,

    // A1: 运行时负载追踪
    /// 最近一次搜索时间（用于 QPS 估算）
    pub(super) search_timestamps: Vec<std::time::Instant>,
    /// 自上次计算后的搜索次数
    pub(super) search_count_since_qps: u64,
    /// 缓存的 QPS 估算值
    pub(super) cached_qps: f32,
    /// 最近搜索中带过滤条件的比例计数
    pub(super) filtered_search_count: u64,
    pub(super) total_search_count: u64,

    // A24: 布隆过滤器训练用的真实查询特征历史（M38/L22: VecDeque 替代 Vec::remove(0)）
    pub(crate) recent_query_features: VecDeque<Vec<f32>>,

    // A15: 搜索延迟滑动窗口（用于 GPTuner DatasetProfile 运行时估算）
    pub(crate) recent_latencies_us: VecDeque<u64>,
    /// 最近插入时间戳，用于估算数据增长速率
    pub(super) insert_timestamps: Vec<std::time::Instant>,
    /// M44 修复：feedback_cache 的上次阈值，从全局 static 移入实例字段，
    /// 避免多个 VectorStore 实例跨实例污染阈值状态。
    pub(crate) feedback_threshold: f32,
    /// M41 修复：查询区域 QuotientFilter，用于学习查询模式
    pub(crate) query_region_qf: crate::quotient_filter::QuotientFilter,
}

impl VectorStore {
    /// BATCH-42-🔴-1：导出自学习引擎完整快照（宪法红线 4，供 flush 落盘）
    pub fn self_learning_snapshot(
        &self,
    ) -> super::super::self_learning::snapshot::SelfLearningSnapshot {
        self.self_learning.self_learning_snapshot()
    }

    /// BATCH-42-🔴-1：从快照恢复自学习引擎（recover_from_disk 路径）
    pub fn restore_self_learning(
        &mut self,
        snap: &super::super::self_learning::snapshot::SelfLearningSnapshot,
    ) {
        self.self_learning.restore_self_learning(snap);
    }

    /// H39: 公共组件初始化（消除构造函数重复代码）
    fn with_router(router: VectorEngineRouter) -> Self {
        Self {
            router,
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
            watermark_embedded: false,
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
            recent_latencies_us: VecDeque::with_capacity(64),
            insert_timestamps: Vec::with_capacity(64),
            feedback_threshold: 0.85,
            // M41 修复：初始化实例级 QuotientFilter
            query_region_qf: crate::quotient_filter::QuotientFilter::with_capacity(4096),
        }
    }

    /// 创建新的向量存储（默认 HNSW，自动路由到 IVF-PQ）
    ///
    /// 🟠-8 审计：dim 无上界 → 巨型 Vec 分配 OOM。与 persist.rs:159 的
    /// MAX_DIM=65536 对齐，拒绝超限维度。
    pub fn new(dim: usize) -> Self {
        const MAX_DIM: usize = 1 << 16; // 65536，远超真实向量维度
        assert!(
            dim <= MAX_DIM,
            "VectorStore::new: dim={dim} exceeds limit {MAX_DIM} (persistent file may be corrupted)"
        );
        Self::with_router(VectorEngineRouter::new(RouterConfig {
            dim,
            ..Default::default()
        }))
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

    /// plan64 切片4c（度量面）：指定距离度量的 featured 构造——pgvector
    /// `CREATE INDEX ... (col vector_l2_ops|vector_ip_ops|vector_cosine_ops)`
    /// 声明的度量族落进 store（搜索/量化/PDX 全链按该度量计算）。
    /// 与 new_featured 同款优化面，仅 RouterConfig.metric 覆盖。
    pub fn new_featured_with_metric(
        dim: usize,
        metric: crate::storage::vector::distance::DistanceMetric,
    ) -> Self {
        let mut store = Self::with_router(VectorEngineRouter::new(RouterConfig {
            dim,
            metric,
            ..Default::default()
        }));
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
        Self::with_router(VectorEngineRouter::new(config))
    }

    /// 使用 HNSW 配置创建（兼容旧 API）
    pub fn with_config(config: HnswConfig) -> Self {
        Self::with_router(VectorEngineRouter::new(RouterConfig {
            dim: config.dim,
            metric: config.metric,
            hnsw_config: config,
            ..Default::default()
        }))
    }

    /// 插入向量（可选元数据 JSON 字符串）
    ///
    /// 返回 false 表示维度不匹配或向量含 NaN/Inf 分量。
    /// BATCH14-🔴-1 修复：调用方（executor/vector_ops）现在检查此返回值，
    /// 不再静默丢弃。NaN/Inf 向量返回 false 时上层报 ValidationError。
    ///
    /// P4.1 优化：先 move vector 到 router（主存储），
    /// 其余消费者从 router 检索后 clone，避免多次 clone 原始向量。
    ///
    /// 编排逻辑（满足铁律 3）：元数据/Bloom/量化/二级索引/水印各阶段
    /// 分别委托给 `store_metadata_if_present` / `update_bloom_filter` /
    /// `quantize_with_turbo` / `propagate_to_secondary_indexes` / `try_embed_watermark`。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, meta: Option<String>) -> bool {
        if vector.len() != self.dim() {
            return false;
        }
        // 🔴-2 审计（已修复 46164344）：NaN/Inf 分量毒化召回率（sum_sq 为 NaN 绕过零范数守卫
        // → cosine 返回 NaN → 堆排序非传递 → 邻居选择损坏）。拒绝含 NaN/Inf 的向量，
        // 与 turbo_quant/quantizer.rs:44 的 is_finite 守卫对齐。
        if vector.iter().any(|x| !x.is_finite()) {
            tracing::warn!(dim = self.dim(), "refusing to insert a vector with NaN/Inf components");
            return false;
        }
        self.store_metadata_if_present(id, meta);
        self.update_bloom_filter(&vector);
        self.quantize_with_turbo(id, &vector);

        // 先存入 router（主索引），move 而非 clone
        self.router.insert(id, vector);

        // 从 router 检索存储的向量引用，子系统 clone 自此处
        let stored = match self.router.get(id).cloned() {
            Some(v) => v,
            None => {
                // router 存储失败（不应发生），但 insert 记录已完成
                self.record_insert_event();
                // A-60: router.insert 已完成（数据已变更），使语义缓存失效
                self.semantic_cache_optimizer.clear();
                return true;
            }
        };

        self.propagate_to_secondary_indexes(id, &stored);
        self.record_insert_event();
        self.try_embed_watermark(id);

        // A-60: 数据插入使语义缓存失效，清空缓存
        self.semantic_cache_optimizer.clear();

        true
    }

    /// 编码并存储元数据（仅当 meta 存在且可成功编码为二进制）
    fn store_metadata_if_present(&mut self, id: VectorId, meta: Option<String>) {
        match meta.and_then(|m| meta_codec::encode_meta_from_json(&m)) {
            Some(binary) => {
                self.metadata.insert(id, binary);
            }
            None => {
                self.metadata.remove(&id);
            }
        }
    }

    /// 计算 Bloom Filter 特征并训练（A-51 修复：与查询侧 k=10 对齐）
    /// insert 路径无 k（top_k）概念，这里用与查询侧一致的默认 k（=10，
    /// 与 VectorStreamConfig::default_k 对齐）作为 features[0]，使 bloom filter
    /// 的正样本（features[0]≈k）与 search 预筛/训练用的查询特征（features[0]=k）
    /// 处于同一特征空间，避免 [0.0,...] 正样本被 oracle 误判为负类。
    fn update_bloom_filter(&mut self, vector: &[f32]) {
        const DEFAULT_BLOOM_TRAIN_K: f32 = 10.0;
        if let Some(ref mut bf) = self.bloom_filter {
            let dim = vector.len();
            let features: Vec<f32> = vec![
                DEFAULT_BLOOM_TRAIN_K,
                dim as f32,
                vector.iter().sum::<f32>() / dim as f32,
                vector.iter().map(|x| x * x).sum::<f32>().sqrt(),
            ];
            bf.insert(&features);
        }
    }

    /// TurboQuant 量化并存储量化码（引用即可，不 clone 原始向量）
    fn quantize_with_turbo(&mut self, id: VectorId, vector: &[f32]) {
        if let Some(ref tq) = self.turbo_quantizer {
            let (codes, norm) = tq.quantize(vector);
            self.quant_codes.insert(id, (codes, norm));
        }
    }

    /// 将向量传播到二级索引（PDX 维度垂直 / IVF² / SVFusion / GraphVector）
    // AUDIT-2026-08-10 处置（P2，未修）：propagate_to_secondary_indexes 对每个
    // 二级索引各 clone 一次 vector（PDX/IVF²/SVFusion/GraphVector = 4 次 to_vec）。
    // 修复：传 &[f32] 引用让各索引自行决定是否 clone。
    fn propagate_to_secondary_indexes(&mut self, id: VectorId, stored: &[f32]) {
        // PDX: 维度垂直存储（自 router 检索 clone）
        if let Some(ref mut pdx) = self.pdx_store {
            pdx.insert_batch(&[(id, stored.to_vec())]);
        }
        // IVF² / SVFusion: 同步插入（自 router 检索 clone）
        if let Some(ref mut ivf2) = self.ivf2 {
            ivf2.insert(id, stored.to_vec(), std::collections::HashMap::new());
        }
        if let Some(ref mut svf) = self.svfusion {
            svf.insert(id, stored.to_vec());
        }
        // Q39/Q55 修复：同步插入到 GraphVectorIndex（TigerVector）
        if let Some(ref mut gv) = self.graph_vector {
            use super::super::graph_vector::GraphVectorNode;
            gv.add_node(GraphVectorNode {
                id,
                label: "vector".into(),
                embedding: stored.to_vec(),
                properties: std::collections::HashMap::new(),
            });
        }
    }

    /// A34: 向量水印嵌入 — 启用水印后在插入路径中刷新水印（版权保护）
    /// 🟠-18.55 修复：仅在首次插入时嵌入一次（幂等锁），反复嵌入会漂移 parity
    /// 载体并覆写 original_neighbor_pairs，导致 verify 断裂。
    fn try_embed_watermark(&mut self, id: VectorId) {
        if self.watermark.is_some()
            && !self.watermark_embedded
            && let Ok(bits) = self.embed_watermark(super::features::WATERMARK_PAYLOAD)
        {
            self.watermark_embedded = true;
            tracing::debug!(
                vector_id = id,
                watermark_bits = bits,
                "A34: vector watermark embedded (one-shot)"
            );
        }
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
        let removed = self.router.remove(id);
        if removed {
            // A-60: 数据删除使语义缓存失效，清空缓存
            self.semantic_cache_optimizer.clear();
        }
        removed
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
}

#[cfg(test)]
mod core_lifecycle_tests {
    use super::*;

    #[test]
    fn insert_nan_vector_rejected() {
        // 🔴-2 审计回归锚：NaN 分量毒化召回率，必须拒绝
        let mut s = VectorStore::new(4);
        let bad = vec![0.0, f32::NAN, 0.0, 0.0];
        assert!(!s.insert(1, bad, None), "NaN 向量拒插");
        assert!(s.is_empty(), "拒插后零残留");
        assert!(!s.insert(2, vec![f32::INFINITY, 0.0, 0.0, 0.0], None), "Inf 同拒");
    }

    #[test]
    fn insert_dim_mismatch_rejected() {
        let mut s = VectorStore::new(4);
        assert!(!s.insert(1, vec![0.1; 8], None));
        assert!(s.is_empty());
    }

    #[test]
    fn insert_invalid_json_clears_old_metadata() {
        // store_metadata_if_present：编码失败 → remove 旧元数据
        let mut s = VectorStore::new(4);
        s.insert(1, vec![0.1; 4], Some("{\"a\":1}".into()));
        assert!(s.metadata.contains_key(&1));
        // 非法 JSON 编码失败 → 清掉旧条目
        s.insert(1, vec![0.1; 4], Some("not-json{{".into()));
        assert!(!s.metadata.contains_key(&1), "非法元数据清旧条目");
    }

    #[test]
    fn insert_raw_meta_stores_bytes() {
        let mut s = VectorStore::new(4);
        let meta = crate::storage::vector::meta_codec::encode_meta_from_json("{\"k\":\"v\"}").unwrap();
        assert!(s.insert_raw_meta(5, vec![0.5; 4], Some(meta.clone())));
        assert_eq!(s.metadata.get(&5), Some(&meta));
        assert_eq!(s.len(), 1);
        // None 元数据不写条目
        assert!(s.insert_raw_meta(6, vec![0.5; 4], None));
        assert!(!s.metadata.contains_key(&6));
        // 维度不符拒绝
        assert!(!s.insert_raw_meta(7, vec![0.5; 8], None));
    }

    #[test]
    fn new_featured_activates_all_optimizations() {
        let s = VectorStore::new_featured(8);
        assert!(s.bloom_filter.is_some(), "bloom 激活");
        assert!(s.turbo_quantizer.is_some(), "turboquant 激活");
        assert!(s.pdx_store.is_some(), "pdx 激活");
        assert!(s.gptuner.is_some(), "gptuner 激活");
        assert!(s.graph_vector.is_some(), "graphvector 激活");
        assert!(s.ivf2.is_some(), "ivf2 激活");
        assert!(s.svfusion.is_some(), "svfusion 激活");
        // 全家桶插入→检索仍工作
        let mut s = s;
        assert!(s.insert(1, vec![0.2; 8], Some("{\"t\":1}".into())));
        let hits = s.search(&[0.2; 8], 3);
        assert_eq!(hits.first().map(|r| r.id), Some(1));
    }

    #[test]
    fn with_config_and_router_config_constructors() {
        let cfg = HnswConfig {
            dim: 6,
            metric: crate::storage::vector::distance::DistanceMetric::L2,
            ..HnswConfig::default()
        };
        let s = VectorStore::with_config(cfg);
        assert_eq!(s.dim(), 6);
        assert_eq!(s.engine_type(), EngineType::Hnsw);

        let s2 = VectorStore::with_router_config(RouterConfig {
            dim: 5,
            ..RouterConfig::default()
        });
        assert_eq!(s2.dim(), 5);
    }

    #[test]
    fn config_accessor_reflects_metric() {
        let cfg = HnswConfig {
            dim: 4,
            metric: crate::storage::vector::distance::DistanceMetric::InnerProduct,
            ..HnswConfig::default()
        };
        let s = VectorStore::with_config(cfg);
        assert_eq!(s.config().metric, crate::storage::vector::distance::DistanceMetric::InnerProduct);
    }

    #[test]
    fn remove_clears_metadata_too() {
        let mut s = VectorStore::new(4);
        s.insert(1, vec![0.1; 4], Some("{\"a\":1}".into()));
        assert!(s.remove(1));
        assert!(!s.metadata.contains_key(&1), "删除连元数据一起清");
        assert!(s.is_empty());
    }
}
