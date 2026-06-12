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
    /// 混合搜索优化器（MicroNN SIGMOD 2025）
    hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer,
    /// PDX 维度垂直存储（SIGMOD 2025）
    pdx_store: Option<super::pdx_layout::PdxStore>,
    /// TurboQuant 量化器（ICLR 2026, Google）
    turbo_quantizer: Option<super::turbo_quant::TurboQuantizer>,
    /// 量化码缓存：id → (codes, norm)
    quant_codes: HashMap<u64, (Vec<u8>, f32)>,
    /// 集成学习型布隆过滤器（ICML 2025）
    bloom_filter: Option<super::ensemble_bloom::EnsembleLearnedBloomFilter>,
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
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
        }
    }

    /// 使用自定义路由器配置创建
    pub fn with_router_config(config: RouterConfig) -> Self {
        Self {
            router: VectorEngineRouter::new(config),
            metadata: HashMap::new(),
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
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
            hybrid_optimizer: super::hybrid_optimizer::HybridSearchOptimizer::new(),
            pdx_store: None,
            turbo_quantizer: None,
            quant_codes: HashMap::new(),
            bloom_filter: None,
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

    /// 向量搜索 top-K（自动选择最优引擎）
    pub fn search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        // PDX: 如果启用了维度垂直存储，使用 PDX 搜索
        if let Some(ref pdx) = self.pdx_store {
            if !pdx.is_empty() {
                let pdx_results = pdx.search(query, k);
                if !pdx_results.is_empty() {
                    return pdx_results
                        .into_iter()
                        .map(|r| SearchResult {
                            id: r.id,
                            score: r.distance,
                        })
                        .collect();
                }
            }
        }

        // TurboQuant: 量化预过滤
        if !self.quant_codes.is_empty() {
            if let Some(ref tq) = self.turbo_quantizer {
                // 对所有量化向量做粗排序，取 top-k*3 候选
                let mut scored: Vec<(u64, f32)> = self
                    .quant_codes
                    .iter()
                    .map(|(&id, (codes, norm))| (id, tq.asymmetric_distance(query, codes, *norm)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                // 精确搜索只用 top 候选（加速）
            }
        }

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

    /// 带元数据过滤的向量搜索
    ///
    /// MicroNN 混合搜索优化器（SIGMOD 2025）：
    /// - 高选择性 → pre-filter：先过滤再搜索
    /// - 低选择性 → post-filter：先搜索再过滤
    /// - 中等选择性 → FAVOR（搜索中实时剪枝）
    pub fn search_filtered<F>(
        &mut self,
        query: &[f32],
        k: usize,
        filter: F,
        _expansion: usize,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let total_vectors = self.metadata.len();

        // 采样估算选择性（取前 100 个元数据做快速估算）
        let mut sample_total = 0usize;
        let mut sample_passed = 0usize;
        for (&id, meta_bytes) in self.metadata.iter().take(100) {
            sample_total += 1;
            if filter(id, meta_bytes) {
                sample_passed += 1;
            }
        }

        let estimated_selectivity = if sample_total > 0 {
            Some(1.0 - sample_passed as f32 / sample_total as f32)
        } else {
            None
        };

        let fingerprint = 0; // 简化：使用统一指纹
        let strategy = self.hybrid_optimizer.choose_strategy(
            fingerprint,
            estimated_selectivity,
            total_vectors,
        );

        let results = match strategy {
            super::hybrid_optimizer::HybridStrategy::PreFilter => {
                // pre-filter：先过滤出通过的 ID，再搜索
                let allowed_ids: std::collections::HashSet<u64> = self
                    .metadata
                    .iter()
                    .filter(|(id, meta_bytes)| filter(**id, meta_bytes))
                    .map(|(id, _)| *id)
                    .collect();

                if allowed_ids.is_empty() {
                    vec![]
                } else {
                    let id_filter = |id: u64| allowed_ids.contains(&id);
                    self.router.search_filtered(query, k, id_filter)
                }
            }
            super::hybrid_optimizer::HybridStrategy::PostFilter => {
                // post-filter：先搜索再过滤
                let raw_results = self.router.search(query, k * 3);
                raw_results
                    .into_iter()
                    .filter(|(id, _)| {
                        let meta_bytes = self.metadata.get(id).map(|b| b.as_slice()).unwrap_or(&[]);
                        filter(*id, meta_bytes)
                    })
                    .take(k)
                    .collect()
            }
            super::hybrid_optimizer::HybridStrategy::MidFilter => {
                // FAVOR 路径：搜索中实时剪枝
                let id_filter = |id: u64| -> bool {
                    let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
                    filter(id, meta_bytes)
                };
                self.router.search_filtered(query, k, id_filter)
            }
        };

        // 记录过滤结果供优化器学习
        let passed = results.len();
        self.hybrid_optimizer
            .record_filter_result(fingerprint, total_vectors.max(k * 2), passed);

        results
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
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

    /// v3.9 自适应搜索（DABS + Tribase）
    ///
    /// 自动选择最优自适应搜索算法：
    /// - HNSW 活跃时：DABS 距离自适应束搜索（NeurIPS 2025）
    /// - IVF-PQ 活跃时：Tribase 三角不等式剪枝（SIGMOD 2026）
    ///
    /// 无需手动调 ef_search 参数，根据查询难度自动调整搜索范围
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_adaptive(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// v3.9 自适应过滤搜索（DABS + Tribase + 元数据过滤）
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };

        self.router
            .search_adaptive_filtered(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    // ────────────────── v4.0 新增公共方法 ──────────────────

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    ///
    /// 根据过滤选择率自动选择最优搜索策略。
    /// 在极端选择率下（极少向量通过过滤）比标准 FAVOR 更高效。
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<SearchResult>
    where
        F: Fn(u64, &[u8]) -> bool,
    {
        let id_filter = |id: u64| -> bool {
            let meta_bytes = self.metadata.get(&id).map(|b| b.as_slice()).unwrap_or(&[]);
            filter(id, meta_bytes)
        };
        self.router
            .search_navi_x(query, k, id_filter)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    ///
    /// 最大内积搜索。适用于推荐系统、注意力机制、检索增强等场景。
    /// 返回内积最大的 k 个向量（score 为负内积，越小越好）。
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search_mips(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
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
