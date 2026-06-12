/// 多引擎向量搜索路由器
///
/// 根据数据量、查询模式自动选择最优引擎：
/// - 小数据集 (<10K)：HNSW（内存紧凑，图搜索快）
/// - 中等数据集 (10K-100K)：HNSW + GPU 批量距离
/// - 大数据集 (>100K)：IVF-PQ（构建快，内存低，搜索快）
/// - 批量查询 (>32 条)：GPU 加速距离计算
///
/// 引擎切换阈值可动态调整。
use super::distance::DistanceMetric;
use super::hnsw::{HnswConfig, HnswIndex, VectorId};
use super::ivf_pq::{IvfPqConfig, IvfPqIndex};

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
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search(query, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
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
