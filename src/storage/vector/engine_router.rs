/// 多引擎向量搜索路由器
///
/// 根据数据量、查询模式自动选择最优引擎：
/// - 小数据集 (<10K)：HNSW（内存紧凑，图搜索快）
/// - 中等数据集 (10K-100K)：HNSW + GPU 批量距离
/// - 大数据集 (>100K)：IVF-PQ（构建快，内存低，搜索快）
/// - 批量查询 (>32 条)：GPU 加速距离计算
///
/// 引擎切换阈值可动态调整。
use std::sync::RwLock;

use super::distance::DistanceMetric;
use super::hnsw::{HnswConfig, HnswIndex, VectorId};
use super::ivf_pq::{IvfPqConfig, IvfPqIndex};
use super::quake_adaptive::{IndexCandidate, UTuneIndexSelector};

/// 引擎类型
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EngineType {
    /// HNSW 图索引（小中数据集，高精度）
    Hnsw,
    /// IVF-PQ 倒排乘积量化（大数据集，高速度低内存）
    IvfPq,
}

/// 引擎路由器配置
#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// 切换到 IVF-PQ 的数据量阈值
    pub ivf_pq_threshold: usize,
    /// GPU 批量距离计算阈值
    pub gpu_batch_threshold: usize,
    /// 自动启用 PQ 压缩的数据量阈值（0 = 不自动）
    pub auto_pq_threshold: usize,
    /// 自动切换 FAVOR 过滤搜索的数据量阈值
    pub favor_threshold: usize,
    /// IVF-PQ 配置
    pub ivf_pq_config: IvfPqConfig,
    /// HNSW 配置
    pub hnsw_config: HnswConfig,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            ivf_pq_threshold: 100_000,
            gpu_batch_threshold: 32,
            auto_pq_threshold: 50_000,
            favor_threshold: 20_000,
            ivf_pq_config: IvfPqConfig {
                nlist: 256,
                nprobe: 8,
                m: 8,
                dim: 128,
                metric: DistanceMetric::Cosine,
                kmeans_iters: 25,
            },
            hnsw_config: HnswConfig {
                m: 16,
                m0: 32,
                ef_construction: 100,
                ef_search: 100,
                level_mult: 1.0 / (16.0f64).ln(),
                metric: DistanceMetric::Cosine,
                dim: 128,
                pq_m: 0,
            },
        }
    }
}

/// 多引擎向量搜索路由器
pub struct VectorEngineRouter {
    config: RouterConfig,
    /// HNSW 引擎（始终存在，用于小数据集）
    hnsw: HnswIndex,
    /// IVF-PQ 引擎（大数据集时启用）
    ivf_pq: Option<IvfPqIndex>,
    /// 当前活跃引擎
    active_engine: EngineType,
    /// IVF-PQ 训练数据缓冲
    training_buffer: Vec<Vec<f32>>,
    /// 是否已完成 IVF-PQ 训练
    ivf_pq_trained: bool,
    /// UTune 不确定性感知索引选择器（复旦 + MSRA 2026）
    utune: RwLock<UTuneIndexSelector>,
}

impl VectorEngineRouter {
    pub fn new(config: RouterConfig) -> Self {
        let dim = config.dim;
        let metric = config.metric;
        let hnsw_config = HnswConfig {
            dim,
            metric,
            ..config.hnsw_config.clone()
        };
        let ivf_pq_config = IvfPqConfig {
            dim,
            metric,
            ..config.ivf_pq_config.clone()
        };

        Self {
            hnsw: HnswIndex::new(hnsw_config),
            ivf_pq: Some(IvfPqIndex::new(ivf_pq_config)),
            active_engine: EngineType::Hnsw,
            training_buffer: Vec::new(),
            ivf_pq_trained: false,
            config,
            utune: RwLock::new(UTuneIndexSelector::new()),
        }
    }

    /// 插入向量（自动路由引擎）
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        // 总是先插入 HNSW
        self.hnsw.insert(id, vector.clone());

        // 缓冲训练数据
        if !self.ivf_pq_trained {
            self.training_buffer.push(vector.clone());
        }

        // 检查是否应该切换到 IVF-PQ
        let total = self.hnsw.len();
        if !self.ivf_pq_trained && total >= self.config.ivf_pq_threshold {
            self.train_ivf_pq();
        }

        // 智能适配：自动启用 PQ 压缩（大数据量节省内存）
        if self.config.auto_pq_threshold > 0
            && total >= self.config.auto_pq_threshold
            && !self.hnsw.is_pq_enabled()
        {
            let pq_m = (self.config.dim / 16).max(4).min(32);
            self.hnsw.enable_pq(pq_m);
        }

        // 如果已训练 IVF-PQ，同时插入
        if self.ivf_pq_trained {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.insert(id, vector);
            }
        }

        true
    }

    /// 搜索 top-K（自动选择引擎）
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        // UTune: 咨询索引选择器，可能覆盖引擎选择
        let (utune_choice, _is_explore) = self.utune.write().unwrap().select();
        let utune_engine = match utune_choice {
            IndexCandidate::Hnsw => EngineType::Hnsw,
            IndexCandidate::IvfPq => EngineType::IvfPq,
            IndexCandidate::Flat => EngineType::Hnsw, // Flat 退化为 HNSW
        };

        // 如果 UTune 建议的引擎已就绪，优先使用 UTune 建议
        let effective_engine = if utune_engine == EngineType::IvfPq && self.ivf_pq_trained {
            EngineType::IvfPq
        } else if utune_engine == EngineType::Hnsw {
            EngineType::Hnsw
        } else {
            self.active_engine
        };

        let start = std::time::Instant::now();
        let results = match effective_engine {
            EngineType::Hnsw => {
                // PQ 加速搜索：数据量 >= pq_search_threshold 且已启用 PQ 时走 rerank
                let total = self.hnsw.len();
                if total >= self.config.auto_pq_threshold && self.hnsw.is_pq_enabled() {
                    self.hnsw.search_with_rerank(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
        };

        // UTune: 记录搜索结果用于反馈学习
        let latency_us = start.elapsed().as_micros() as u64;
        let recall_est = if results.len() >= k { 0.95 } else if results.is_empty() { 0.0 } else { results.len() as f32 / k as f32 };
        self.utune.write().unwrap().record_result(utune_choice, latency_us, recall_est);

        results
    }

    /// 智能过滤搜索：根据数据量自动选择 FAVOR（实时剪枝）或 over-fetch
    ///
    /// - < favor_threshold: over-fetch（小数据集全部在缓存，over-fetch 更快）
    /// - >= favor_threshold: FAVOR 实时剪枝（大数据集减少无效搜索）
    pub fn search_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let total = self.hnsw.len();
        let use_favor = total >= self.config.favor_threshold;

        match self.active_engine {
            EngineType::Hnsw => {
                if use_favor {
                    // 大数据集：FAVOR 实时剪枝
                    self.hnsw.search_filtered(query, k, filter)
                } else {
                    // 小数据集：over-fetch + filter（缓存友好）
                    let candidates = self.hnsw.search(query, k * 5);
                    let mut result: Vec<(VectorId, f32)> = candidates
                        .into_iter()
                        .filter(|(id, _)| filter(*id))
                        .collect();
                    result.truncate(k);
                    result
                }
            }
            EngineType::IvfPq => {
                // IVF-PQ: over-fetch + filter
                let candidates = self.search(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// 批量搜索（超过阈值自动用 GPU 加速）
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() { return vec![]; }

        // 小批量直接 CPU
        if queries.len() < self.config.gpu_batch_threshold {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }

        // 大批量：根据引擎选择策略
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.batch_search(queries, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.batch_search(queries, k)
                } else {
                    self.hnsw.batch_search(queries, k)
                }
            }
        }
    }

    /// 删除向量
    pub fn remove(&mut self, id: VectorId) -> bool {
        let hnsw_ok = self.hnsw.remove(id);
        if self.ivf_pq_trained {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.remove(id);
            }
        }
        hnsw_ok
    }

    pub fn len(&self) -> usize { self.hnsw.len() }
    pub fn is_empty(&self) -> bool { self.hnsw.is_empty() }
    pub fn active_engine(&self) -> EngineType { self.active_engine }

    /// 获取当前引擎类型（别名）
    pub fn current_engine(&self) -> EngineType { self.active_engine }

    /// 获取 HNSW 引用（用于 VectorStore 代理）
    pub fn get_hnsw(&self) -> &HnswIndex { &self.hnsw }

    /// 获取向量维度
    pub fn dim(&self) -> usize { self.config.dim }

    /// 获取快照
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.hnsw.snapshot()
    }

    /// 碎片压缩
    pub fn compact(&mut self) -> f64 {
        self.hnsw.compact()
    }

    // ────────────────── v3.9 新增：DABS + Tribase 路由 ──────────────────

    /// DABS 距离自适应搜索（NeurIPS 2025）
    ///
    /// 自动选择引擎执行 DABS 搜索：
    /// - HNSW 活跃时：使用 search_dabs（距离自适应束搜索）
    /// - IVF-PQ 活跃时：使用 search_tribase（三角不等式剪枝）
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs(query, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search_tribase(query, k)
                } else {
                    self.hnsw.search_dabs(query, k)
                }
            }
        }
    }

    /// DABS 过滤搜索（距离自适应 + 结构化过滤）
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs_filtered(query, k, filter),
            EngineType::IvfPq => {
                // IVF-PQ: Tribase 搜索 + 过滤
                let candidates = self.search_adaptive(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// 手动切换引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        match engine {
            EngineType::IvfPq if !self.ivf_pq_trained => {
                // 需要先训练
                self.train_ivf_pq();
            }
            _ => {}
        }
        self.active_engine = engine;
    }

    /// 返回 HNSW 索引引用（用于持久化等）
    pub fn hnsw_index(&self) -> &HnswIndex { &self.hnsw }

    /// 返回 IVF-PQ 索引引用
    pub fn ivf_pq_index(&self) -> Option<&IvfPqIndex> { self.ivf_pq.as_ref() }

    /// UTune: 获取各索引的平均延迟统计
    pub fn utune_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        self.utune.read().unwrap().get_stats()
    }

    // ────────────────── v4.0 新增路由方法 ──────────────────

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    ///
    /// 根据过滤选择率自动选择最优搜索策略：
    /// - 高选择率：标准 FAVOR
    /// - 低选择率：过滤优先
    /// - 极低选择率：暴力搜索
    pub fn search_navi_x<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    ///
    /// 最大内积搜索，适用于推荐系统、注意力机制等场景。
    /// 仅通过 HNSW 引擎提供（图索引 MIPS 优化）。
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }

    // ────────────────── 内部方法 ──────────────────

    /// 训练 IVF-PQ 引擎
    fn train_ivf_pq(&mut self) {
        if self.ivf_pq_trained { return; }
        if self.training_buffer.is_empty() { return; }

        // 从 HNSW 收集所有向量作为训练数据
        let all_vectors: Vec<Vec<f32>> = self.hnsw.snapshot()
            .into_iter()
            .map(|(_, v)| v)
            .collect();

        if all_vectors.len() < self.config.ivf_pq_config.nlist {
            return; // 数据量不够训练
        }

        if let Some(ref mut ivf) = self.ivf_pq {
            ivf.train(&all_vectors);
            // 将已有数据插入 IVF-PQ
            for (id, vec) in self.hnsw.snapshot() {
                ivf.insert(id, vec);
            }
            self.ivf_pq_trained = true;
            self.active_engine = EngineType::IvfPq;
            self.training_buffer.clear();
        }
    }
}
