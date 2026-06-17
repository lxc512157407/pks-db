/// 多引擎向量搜索路由器 — 核心结构和基础操作
use parking_lot::RwLock;

use super::super::crack_ivf::{CrackIvfConfig, CrackIvfIndex};
use super::super::hnsw::{HnswConfig, HnswIndex, VectorId};
use super::super::ivf_pq::{IvfPqConfig, IvfPqIndex};
use super::super::quake_adaptive::{IndexCandidate, QuakePartitionManager, UTuneIndexSelector};
use super::{EngineType, RouterConfig};

/// 多引擎向量搜索路由器
pub struct VectorEngineRouter {
    pub(crate) config: RouterConfig,
    /// HNSW 引擎（始终存在，用于小数据集）
    pub(crate) hnsw: HnswIndex,
    /// IVF-PQ 引擎（大数据集时启用）
    pub(crate) ivf_pq: Option<IvfPqIndex>,
    /// 当前活跃引擎
    pub(crate) active_engine: EngineType,
    /// IVF-PQ 训练数据缓冲
    pub(crate) training_buffer: Vec<Vec<f32>>,
    /// 是否已完成 IVF-PQ 训练
    pub(crate) ivf_pq_trained: bool,
    /// UTune 不确定性感知索引选择器
    pub(crate) utune: RwLock<UTuneIndexSelector>,
    /// Quake 自适应分区管理器
    pub(crate) quake: RwLock<QuakePartitionManager>,
    /// CrackIVF 自适应裂变索引（零冷启动搜索）
    pub(crate) crack_ivf: Option<CrackIvfIndex>,
    /// A26: GustANN GPU+SSD 协同搜索调度器（用于 batch_search 负载均衡统计）
    pub(crate) gustann_scheduler: std::sync::Mutex<super::super::turbo_quant::GustAnnScheduler>,
}

impl VectorEngineRouter {
    /// 创建新的路由器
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
            quake: RwLock::new(QuakePartitionManager::new()),
            crack_ivf: Some(CrackIvfIndex::new(CrackIvfConfig {
                dim,
                metric,
                ..Default::default()
            })),
            gustann_scheduler: std::sync::Mutex::new(
                super::super::turbo_quant::GustAnnScheduler::default(),
            ),
        }
    }

    /// 插入向量（自动路由引擎）
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        self.hnsw.insert(id, vector.clone());
        if !self.ivf_pq_trained {
            self.training_buffer.push(vector.clone());
        }
        let total = self.hnsw.len();
        if !self.ivf_pq_trained && total >= self.config.ivf_pq_threshold {
            self.train_ivf_pq();
        }
        if self.config.auto_pq_threshold > 0
            && total >= self.config.auto_pq_threshold
            && !self.hnsw.is_pq_enabled()
        {
            let pq_m = (self.config.dim / 16).clamp(4, 32);
            self.hnsw.enable_pq(pq_m);
        }
        if self.ivf_pq_trained {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.insert(id, vector.clone());
            }
        }
        // CrackIVF: 同步插入（零冷启动搜索）
        if let Some(ref mut ci) = self.crack_ivf {
            ci.insert(id, vector.clone());
        }

        // ER2 修复：降低同步图优化的频率以减少延迟突变。
        // 原：每 1000 条触发 FastHNSW，每 5000 条触发 RevisitingPG
        // 修复后：每 5000 条触发 FastHNSW，每 20000 条触发 RevisitingPG
        // 这减少了 insert 路径中的同步阻塞频率，同时保持图质量。
        // 长期方案应将优化移至异步后台线程。
        if total > 0 && total.is_multiple_of(5000) {
            let stats = self.hnsw.optimize_fasthnsw();
            tracing::debug!(pruned = stats.pruned_edges, total, "FastHNSW 优化完成");
        }
        if total > 0 && total.is_multiple_of(20000) {
            let stats = self.hnsw.optimize_revisiting_pg();
            tracing::debug!(pruned = stats.total_pruned, total, "RevisitingPG 优化完成");
        }
        true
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

    pub fn len(&self) -> usize {
        self.hnsw.len()
    }
    pub fn is_empty(&self) -> bool {
        self.hnsw.is_empty()
    }
    pub fn active_engine(&self) -> EngineType {
        self.active_engine
    }
    pub fn current_engine(&self) -> EngineType {
        self.active_engine
    }
    pub fn get_hnsw(&self) -> &HnswIndex {
        &self.hnsw
    }
    pub fn dim(&self) -> usize {
        self.config.dim
    }

    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.hnsw.snapshot()
    }
    pub fn compact(&mut self) -> f64 {
        self.hnsw.compact()
    }

    /// 手动切换引擎
    pub fn set_engine(&mut self, engine: EngineType) {
        match engine {
            EngineType::IvfPq if !self.ivf_pq_trained => {
                self.train_ivf_pq();
            }
            _ => {}
        }
        self.active_engine = engine;
    }

    pub fn hnsw_index(&self) -> &HnswIndex {
        &self.hnsw
    }
    pub fn ivf_pq_index(&self) -> Option<&IvfPqIndex> {
        self.ivf_pq.as_ref()
    }

    /// UTune: 获取各索引的平均延迟统计
    pub fn utune_stats(&self) -> Vec<(IndexCandidate, f64, usize)> {
        self.utune.read().get_stats()
    }

    /// 训练 IVF-PQ 引擎
    pub(crate) fn train_ivf_pq(&mut self) {
        if self.ivf_pq_trained {
            return;
        }
        if self.training_buffer.is_empty() {
            return;
        }
        // H25: 快照只取一次，避免全量 clone 两次造成双倍内存峰值
        let snapshot: Vec<(VectorId, Vec<f32>)> = self.hnsw.snapshot();
        let all_vectors: Vec<Vec<f32>> =
            snapshot.iter().map(|(_, v)| v.clone()).collect();
        if all_vectors.len() < self.config.ivf_pq_config.nlist {
            return;
        }
        if let Some(ref mut ivf) = self.ivf_pq {
            ivf.train(&all_vectors);
            // H42 修复：用 into_iter 移动 snapshot 中的 vector，避免第三次 clone
            for (id, vec) in snapshot.into_iter() {
                ivf.insert(id, vec);
            }
            self.ivf_pq_trained = true;
            self.active_engine = EngineType::IvfPq;
            self.training_buffer.clear();
        }
    }
}
