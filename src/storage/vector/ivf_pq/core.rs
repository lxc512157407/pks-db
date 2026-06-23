//! IvfPqIndex 主结构体及基础方法
//!
//! 实现成熟度: [Full]
//!
//! IVF-PQ 向量索引引擎的核心定义，包含配置、结构体、构造函数、
//! 向量插入、删除等基础操作。

use parking_lot::RwLock;
use std::collections::HashMap;

use super::super::distance::{distance, DistanceMetric};
use super::super::hnsw::VectorId;
use super::super::quake_adaptive::{PartitionAction, QuakePartitionManager};

/// IVF-PQ 配置
#[derive(Debug, Clone)]
pub struct IvfPqConfig {
    /// 聚类数量（典型值：sqrt(N) 到 4*sqrt(N)）
    pub nlist: usize,
    /// 搜索时扫描的聚类数（典型值：nlist/8 到 nlist/4）
    pub nprobe: usize,
    /// PQ 子空间数量（必须整除 dim，典型值：8 或 16）
    pub m: usize,
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// kmeans 迭代次数
    pub kmeans_iters: usize,
}

impl Default for IvfPqConfig {
    fn default() -> Self {
        Self {
            nlist: 256,
            nprobe: 8,
            m: 8,
            dim: 128,
            metric: DistanceMetric::L2,
            kmeans_iters: 25,
        }
    }
}

/// IVF-PQ 索引
pub struct IvfPqIndex {
    pub(crate) config: IvfPqConfig,
    /// 聚类中心：nlist × dim
    pub(crate) centroids: Vec<Vec<f32>>,
    /// 倒排列表：cluster_id → [(vector_id, pq_code)]
    pub(crate) inverted_lists: Vec<Vec<(VectorId, Vec<u8>)>>,
    /// PQ 码本：m 个子空间，每个子空间 256 个中心，每个中心 dim/m 维
    pub(crate) codebooks: Vec<Vec<Vec<f32>>>,
    /// 原始向量存储（用于 rerank）
    pub(crate) vectors: HashMap<VectorId, Vec<f32>>,
    /// 是否已训练
    pub(crate) trained: bool,
    /// 已插入的向量总数
    pub(crate) total_inserted: usize,
    /// Quake 自适应分区管理器（SIGMOD 2026）
    pub(crate) quake_manager: RwLock<QuakePartitionManager>,
    /// 查询时间戳（用于 Quake record_query）
    pub(crate) query_tick: RwLock<u64>,
    /// A4: 运行时 nprobe 覆盖（由 λ-Tune 推荐驱动，None 时用 config 默认值）
    pub(crate) runtime_nprobe: Option<usize>,
    /// B62: 反向映射 vector_id → cluster_id，删除时直接定位聚类，避免线性扫描
    pub(crate) vector_cluster: HashMap<VectorId, usize>,
}

impl IvfPqIndex {
    /// 创建新的 IVF-PQ 索引
    pub fn new(config: IvfPqConfig) -> Self {
        let nlist = config.nlist;
        Self {
            config,
            centroids: Vec::new(),
            inverted_lists: vec![Vec::new(); nlist],
            codebooks: Vec::new(),
            vectors: HashMap::new(),
            trained: false,
            total_inserted: 0,
            quake_manager: RwLock::new(QuakePartitionManager::new()),
            query_tick: RwLock::new(0),
            runtime_nprobe: None,
            vector_cluster: HashMap::new(),
        }
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        if !self.trained {
            return false;
        }
        if vector.len() != self.config.dim {
            return false;
        }

        // 分配到最近聚类
        let cid = super::train::nearest_centroid(&vector, &self.centroids, self.config.metric);

        // PQ 编码
        let code = self.encode_pq(&vector);

        self.inverted_lists[cid].push((id, code));
        self.vectors.insert(id, vector);
        self.vector_cluster.insert(id, cid);
        self.total_inserted += 1;

        // Quake: 更新分区大小
        self.quake_manager
            .write()
            .update_size(cid, self.inverted_lists[cid].len());
        true
    }

    /// 删除向量
    pub fn remove(&mut self, id: VectorId) -> bool {
        if self.vectors.remove(&id).is_none() {
            return false;
        }
        self.total_inserted -= 1;
        // B62: 通过反向映射直接定位聚类，避免线性扫描所有倒排列表
        if let Some(cid) = self.vector_cluster.remove(&id) {
            if cid < self.inverted_lists.len() {
                if let Some(pos) = self.inverted_lists[cid]
                    .iter()
                    .position(|(vid, _)| *vid == id)
                {
                    self.inverted_lists[cid].remove(pos);
                    return true;
                }
            }
        }
        // Fallback: 旧数据可能无反向映射
        for list in &mut self.inverted_lists {
            if let Some(pos) = list.iter().position(|(vid, _)| *vid == id) {
                list.remove(pos);
                return true;
            }
        }
        true
    }

    pub fn len(&self) -> usize {
        self.total_inserted
    }
    pub fn is_empty(&self) -> bool {
        self.total_inserted == 0
    }
    pub fn is_trained(&self) -> bool {
        self.trained
    }

    /// 返回配置引用
    pub fn config(&self) -> &IvfPqConfig {
        &self.config
    }

    /// Quake: 检查分区维护决策
    pub fn check_quake_actions(&self) -> Vec<(usize, PartitionAction)> {
        self.quake_manager.read().decide_actions()
    }

    /// A4: 运行时设置 nprobe 覆盖（由 λ-Tune 推荐驱动）
    pub fn set_nprobe(&mut self, nprobe: usize) {
        if nprobe > 0 {
            self.runtime_nprobe = Some(nprobe);
        }
    }

    // ────────────────── 内部方法 ──────────────────

    /// 找到最近的 nprobe 个聚类
    pub(crate) fn find_probe_clusters(&self, query: &[f32]) -> Vec<usize> {
        let mut dists: Vec<(usize, f32)> = self
            .centroids
            .iter()
            .enumerate()
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        // A4: 优先使用运行时推荐的 nprobe，fallback 到 config 默认值
        let effective_nprobe = self.runtime_nprobe.unwrap_or(self.config.nprobe);
        dists[..effective_nprobe.min(dists.len())]
            .iter()
            .map(|(i, _)| *i)
            .collect()
    }

    /// 获取额外的探测聚类（排除已探测的，候选不足时使用）
    pub(crate) fn find_extra_probe_clusters(
        &self,
        query: &[f32],
        already_probed: &[usize],
    ) -> Vec<usize> {
        let probed_set: std::collections::HashSet<usize> = already_probed.iter().copied().collect();
        let mut dists: Vec<(usize, f32)> = self
            .centroids
            .iter()
            .enumerate()
            .filter(|(i, _)| !probed_set.contains(i))
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let extra = self.config.nprobe.min(dists.len());
        dists[..extra].iter().map(|(i, _)| *i).collect()
    }

    /// PQ 编码：将向量编码为 m 个字节
    pub(crate) fn encode_pq(&self, vector: &[f32]) -> Vec<u8> {
        let m = self.config.m;
        // B98: 验证维度整除性，dim % m != 0 时 PQ 编码不完整（丢失尾部维度）
        debug_assert!(
            self.config.dim % m == 0,
            "B98: dim={} 不能被 m={} 整除，PQ 编码将丢失尾部维度",
            self.config.dim,
            m
        );
        if self.config.dim % m != 0 {
            tracing::error!(
                dim = self.config.dim,
                m,
                "B98: 维度整除性校验失败，PQ 编码不完整（配置错误）"
            );
        }
        let sub_dim = self.config.dim / m;
        let mut code = Vec::with_capacity(m);

        for sub in 0..m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vec = &vector[start..end];
            // 找最近的码本中心
            let best = self.codebooks[sub]
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let da: f32 = sub_vec
                        .iter()
                        .zip(a.iter())
                        .map(|(x, y)| (x - y) * (x - y))
                        .sum();
                    let db: f32 = sub_vec
                        .iter()
                        .zip(b.iter())
                        .map(|(x, y)| (x - y) * (x - y))
                        .sum();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            code.push(best as u8);
        }
        code
    }

    /// PQ 近似距离（非对称距离查询，ADC）
    pub(crate) fn pq_distance(&self, query: &[f32], code: &[u8]) -> f32 {
        let m = self.config.m;
        let sub_dim = self.config.dim / m;
        let mut dist = 0.0f32;

        for (sub, &code_byte) in code.iter().enumerate().take(m) {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_query = &query[start..end];
            // B99: 码本索引越界检查，codebook 大小非 256 时防止 panic
            let codebook_size = self.codebooks.get(sub).map_or(0, |c| c.len());
            if code_byte as usize >= codebook_size {
                tracing::error!(
                    sub,
                    code_byte,
                    codebook_size,
                    "B99: 码本索引越界，跳过该子空间"
                );
                continue;
            }
            let centroid = &self.codebooks[sub][code_byte as usize];
            let d: f32 = sub_query
                .iter()
                .zip(centroid.iter())
                .map(|(x, y)| (x - y) * (x - y))
                .sum();
            dist += d;
        }
        dist
    }
}
