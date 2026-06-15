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
    /// 语义缓存优化器（RL 检索参数 + 缓存复用）
    pub(crate) semantic_cache_optimizer: super::super::semantic_cache::SemanticCacheOptimizer,
    /// GustANN GPU+SSD 协同搜索调度器（SIGMOD 2025, 清华）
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

    // A24: 布隆过滤器训练用的真实查询特征历史
    pub(crate) recent_query_features: Vec<Vec<f32>>,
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
            recent_query_features: Vec::with_capacity(32),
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
            recent_query_features: Vec::with_capacity(32),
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
            recent_query_features: Vec::with_capacity(32),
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
                0.0, // 统一用 0（查询时无 id，保持 insert/search 特征一致）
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

    // ── A1: 运行时负载追踪 ──

    /// A1: 记录一次搜索（由 search() 调用）
    pub(crate) fn record_search(&mut self, has_filter: bool) {
        let now = std::time::Instant::now();
        // 只保留最近 60 秒的时间戳
        let cutoff = now - std::time::Duration::from_secs(60);
        self.search_timestamps.retain(|t| *t > cutoff);
        self.search_timestamps.push(now);
        self.search_count_since_qps += 1;
        self.total_search_count += 1;
        if has_filter {
            self.filtered_search_count += 1;
        }
        // 每 10 次搜索更新 QPS 缓存
        if self.search_count_since_qps >= 10 {
            self.update_qps_cache();
        }
    }

    /// A1: 基于最近搜索时间戳估算 QPS
    fn update_qps_cache(&mut self) {
        self.search_count_since_qps = 0;
        if self.search_timestamps.len() < 2 {
            self.cached_qps = 100.0; // 默认值
            return;
        }
        let now = std::time::Instant::now();
        let duration = now.duration_since(self.search_timestamps[0]);
        let secs = duration.as_secs_f32().max(0.001);
        let qps = self.search_timestamps.len() as f32 / secs;
        // EMA 平滑：70% 新值 + 30% 旧值
        self.cached_qps = self.cached_qps * 0.3 + qps * 0.7;
    }

    /// A1: 估算当前 QPS（由 search() 用于 WorkloadProfile）
    pub(crate) fn estimated_qps(&self) -> f32 {
        self.cached_qps.max(1.0) // 不低于 1.0
    }

    /// A1: 获取最近搜索中的过滤比例
    pub(crate) fn recent_filter_ratio(&self) -> f32 {
        if self.total_search_count == 0 {
            return 0.5; // 默认估计
        }
        self.filtered_search_count as f32 / self.total_search_count as f32
    }

    /// 手动切换到指定引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        self.router.set_engine(engine);
    }

    /// 启用 TurboQuant 向量量化（ICLR 2026, Google）
    ///
    /// 启用后，insert 时自动量化压缩，search 时支持非对称距离计算。
    /// 同时训练 HPC-ColPali 多向量压缩器码本（ColPali pipeline）。
    pub fn enable_turbo_quant(&mut self) {
        if self.turbo_quantizer.is_none() {
            let tq = super::super::turbo_quant::TurboQuantizer::new(self.dim());
            // 记录 TurboQuant 3-bit 量化压缩比
            let ratio = tq.compression_ratio();
            tracing::info!(compression_ratio = ratio, "TurboQuant 量化已启用");
            self.turbo_quantizer = Some(tq);
            // 根据向量数量配置 GustAnn 调度器
            let num_partitions = 4;
            let gpu_batch_size = 256;
            self.gust_scheduler =
                super::super::turbo_quant::GustAnnScheduler::new(num_partitions, gpu_batch_size);

            // HPC-ColPali: 训练多向量压缩器码本（K-Means 量化 + 注意力引导剪枝）
            // 用已有向量训练；若暂无数据，合成占位 patch 初始化码本
            let dim = self.dim();
            let snapshot = self.router.snapshot();
            let patches: Vec<Vec<f32>> = if snapshot.is_empty() {
                (0..8).map(|i| vec![i as f32 * 0.1; dim]).collect()
            } else {
                snapshot.into_iter().map(|(_, v)| v).collect()
            };
            self.gust_scheduler.train_multi_vector_compressor(&patches);
            let compressed = self.gust_scheduler.compress_multi_vector(&patches);
            tracing::debug!(
                original_patches = patches.len(),
                compressed_patches = compressed.len(),
                "HPC-ColPali 多向量压缩器已训练"
            );
        }
    }

    /// 获取 GustAnn 调度器的 GPU 批处理参数
    pub fn gustann_config(&self) -> (usize, usize) {
        self.gust_scheduler.gpu_batch_params()
    }

    /// 启用 PDX 维度垂直存储（SIGMOD 2025）
    ///
    /// 启用后，insert 时自动写入维度垂直布局，search 时支持 BOND 精确剪枝。
    pub fn enable_pdx(&mut self) {
        if self.pdx_store.is_none() {
            self.pdx_store = Some(super::super::pdx_layout::PdxStore::new(self.dim()));
        }
    }

    /// 启用 Ensemble Learned Bloom Filter（ICML 2025）
    ///
    /// 启用后，insert 时自动训练布隆过滤器，search 时作为预筛跳过不匹配区域。
    pub fn enable_bloom_filter(&mut self) {
        if self.bloom_filter.is_none() {
            self.bloom_filter =
                Some(super::super::ensemble_bloom::EnsembleLearnedBloomFilter::new(4, 3, 1024));
        }
    }

    /// 对 IVF-PQ 分区做均衡重分配
    ///
    /// 调用 HybridSearchOptimizer::partition_search_space() 对倒排列表做再平衡，
    /// 保证每个分区大小相近，避免标准 K-Means 的分区不均问题。
    /// 返回 (vector_id, partition_id) 列表。
    pub fn balance_partitions(&self, num_partitions: usize) -> Vec<(u64, usize)> {
        let snapshot = self.router.snapshot();
        let assignments: Vec<(u64, Vec<f32>)> = snapshot
            .iter()
            .map(|(id, vec)| (*id, vec.clone()))
            .collect();
        self.hybrid_optimizer
            .partition_search_space(&assignments, num_partitions)
    }

    /// 获取共享扫描用的分区数据
    ///
    /// 利用 SharedPartitionScan 合并批量查询的 I/O：
    /// 多个查询需要扫描相同分区时，只扫描一次分区数据，
    /// 通过同时计算多个查询的距离来减少重复 I/O。
    /// 返回每个查询的 top-K 结果 (vector_id, distance)。
    pub fn shared_scan(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(u64, f32)>> {
        if queries.is_empty() {
            return Vec::new();
        }
        let snapshot = self.router.snapshot();
        let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![(
            0,
            snapshot.iter().map(|(id, _)| *id).collect(),
            snapshot
                .iter()
                .flat_map(|(_, v)| v.iter().copied())
                .collect(),
        )];
        let query_partitions: Vec<Vec<usize>> = queries.iter().map(|_| vec![0]).collect();
        self.hybrid_optimizer
            .shared_partition_scan(queries, &partition_data, &query_partitions, k)
            .into_iter()
            .map(|results| {
                results
                    .into_iter()
                    .map(|r| (r.vector_id, r.distance))
                    .collect()
            })
            .collect()
    }

    /// 训练布隆过滤器的学习型预言器（用已有数据特征作为正样本，真实查询特征作负样本）
    pub fn train_bloom_oracles(&mut self) {
        let dim = self.dim() as f32;
        if let Some(ref mut bf) = self.bloom_filter {
            // A24: 优先使用真实查询特征作负样本
            let negatives: Vec<Vec<f32>> = if self.recent_query_features.len() >= 5 {
                // 有足够真实查询历史：用真实查询特征的反向（不匹配）作为负样本
                let mut negs: Vec<Vec<f32>> = self
                    .recent_query_features
                    .iter()
                    .take(10)
                    .map(|feat| {
                        // 负样本：给真实查询特征加偏移量，模拟"不应匹配的查询"
                        feat.iter().map(|&x| x + 0.3 - x * 0.2).collect()
                    })
                    .collect();
                // 同时保留一些随机负样本增加多样性
                for i in 0..5 {
                    negs.push(vec![
                        ((i % 7) as f32 * 0.7).sin(),
                        dim * 0.8,
                        ((i % 5) as f32 * 0.4).cos(),
                        ((i % 3 + 1) as f32 * 0.3 + 0.1),
                    ]);
                }
                tracing::info!(
                    real_features = self.recent_query_features.len(),
                    generated_negatives = negs.len(),
                    "A24: 使用真实查询特征生成负样本"
                );
                negs
            } else {
                // 查询历史不足：回退到分布估计（比纯 sin/cos 更好但不理想）
                tracing::debug!("A24: 查询特征不足，使用分布估计负样本");
                (0..10)
                    .map(|i| {
                        vec![
                            0.0,
                            dim,
                            (i as f32 * 0.5).sin() * dim * 0.1,
                            ((i as f32 * 0.3).cos()).abs() * dim * 0.05 + 1.0,
                        ]
                    })
                    .collect()
            };
            bf.train_oracles(&negatives);
        }
    }

    /// 启用向量级 RBAC 权限控制（HONEYBEE, SIGMOD 2025）
    ///
    /// 启用后，可通过 `search_with_rbac` 进行带用户权限过滤的搜索。
    pub fn enable_rbac(&mut self) {
        if self.rbac.is_none() {
            self.rbac = Some(super::super::rbac::VectorRbac::new());
        }
    }

    /// 启用 GPTuner 索引参数优化器（VLDB 2026）
    ///
    /// 启用后，搜索时自动推荐最优 ef_search / M / nprobe 参数。
    pub fn enable_gptuner(&mut self) {
        if self.gptuner.is_none() {
            self.gptuner = Some(super::super::gptuner::GPTuner::new(
                super::super::gptuner::GPTunerConfig::default(),
            ));
        }
    }

    /// 启用图+向量融合索引（TigerVector VLDB 2025）
    pub fn enable_graph_vector(&mut self) {
        if self.graph_vector.is_none() {
            self.graph_vector = Some(super::super::graph_vector::GraphVectorIndex::new(
                self.dim(),
                super::super::distance::DistanceMetric::L2,
            ));
        }
    }

    /// 启用 IVF² 属性融合索引（ICML 2025）
    pub fn enable_ivf2(&mut self) {
        if self.ivf2.is_none() {
            self.ivf2 = Some(super::super::ivf2::Ivf2Index::new(
                super::super::ivf2::Ivf2Config {
                    dim: self.dim(),
                    ..Default::default()
                },
            ));
        }
    }

    /// 启用 SVFusion CPU-GPU 协同引擎（VLDB 2025）
    pub fn enable_svfusion(&mut self) {
        if self.svfusion.is_none() {
            self.svfusion = Some(super::super::svfusion::SVFusionEngine::new(
                super::super::svfusion::SVFusionConfig::default(),
            ));
        }
    }

    /// 启用向量水印（版权保护）
    pub fn enable_watermark(&mut self) {
        if self.watermark.is_none() {
            self.watermark = Some(super::super::watermark::VectorWatermark::new(
                super::super::watermark::WatermarkConfig::default(),
            ));
        }
    }

    /// 带用户权限过滤的搜索
    ///
    /// 根据用户角色对应的命名空间权限，过滤掉用户无权访问的向量。
    /// 若未启用 RBAC，则退化为普通搜索。
    ///
    /// **过度搜索策略**：先搜 k/searchable_ratio 倍（上限 k*10），
    /// 再过滤无权限向量，最后截断到 k，避免结果远少于 k 的问题。
    pub fn search_with_rbac(&mut self, query: &[f32], k: usize, user_id: u64) -> Vec<SearchResult> {
        if let Some(ref rbac) = self.rbac {
            let searchable = rbac.get_searchable_vectors(user_id);
            let total = self.len();
            let searchable_ratio = searchable.len() as f32 / total.max(1) as f32;
            // 过度搜索以补偿过滤导致的结果减少
            let over_fetch = if searchable_ratio > 0.0 {
                (k as f32 / searchable_ratio).ceil() as usize
            } else {
                k
            };
            let search_k = over_fetch.min(k * 10).max(k);

            self.router
                .search(query, search_k)
                .into_iter()
                .filter(|(id, _)| searchable.contains(id))
                .take(k)
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.search(query, k)
        }
    }
}
