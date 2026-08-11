//! CrackIVF 核心数据结构与配置
//!
//! 实现成熟度: [Partial]
//!
//! 定义 CrackIvfConfig（配置）、CrackPartition（自适应分区）
//! 和 CrackIvfIndex（索引主体）的数据结构，以及基本操作
//! （new、insert、len、is_empty 等）。

use std::collections::HashMap;

use crate::storage::vector::distance::{DistanceMetric, distance};
use crate::storage::vector::hnsw::VectorId;

/// CrackIVF 配置
#[derive(Debug, Clone)]
pub struct CrackIvfConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// 最大分区数（达到后不再裂开）
    pub max_partitions: usize,
    /// 分裂阈值：分区中向量数超过此值才考虑裂开
    pub split_threshold: usize,
    /// 搜索时扫描的分区数
    pub nprobe: usize,
    /// 裂开触发阈值：总向量数达到此值后才允许裂开（全局裂开 + 分区级裂开都受约束）。
    ///
    /// BATCH16-🟡-10（已实现）：`0` = 不限制（保持原行为，任何量级都按
    /// `split_threshold` 自适应裂开）；`> 0` = 小数据集（向量数 < 阈值）
    /// 完全不裂开，避免对少量数据过度 k-means 聚类优化（首次查询延迟
    /// ~10-50ms 且无收益）。
    pub crack_threshold: usize,
}

impl Default for CrackIvfConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            max_partitions: 256,
            split_threshold: 100,
            nprobe: 8,
            crack_threshold: 0,
        }
    }
}

/// 自适应分区
#[derive(Debug, Clone)]
pub(super) struct CrackPartition {
    /// 分区中心（所有向量的均值）
    pub centroid: Vec<f32>,
    /// 分区内的向量 ID
    pub members: Vec<VectorId>,
}

/// CrackIVF 索引
pub struct CrackIvfIndex {
    pub(super) config: CrackIvfConfig,
    /// 自适应分区列表
    pub(super) partitions: Vec<CrackPartition>,
    /// 原始向量存储
    pub(super) vectors: HashMap<VectorId, Vec<f32>>,
    /// 是否已初始化（至少有一个分区）
    pub(super) initialized: bool,
    /// 总查询次数（用于追踪自适应进度）
    pub(super) query_count: usize,
}

impl CrackIvfIndex {
    /// 创建新的 CrackIVF 索引
    pub fn new(config: CrackIvfConfig) -> Self {
        Self {
            config,
            partitions: Vec::new(),
            vectors: HashMap::new(),
            initialized: false,
            query_count: 0,
        }
    }

    /// 插入向量（无需训练，直接存储）
    ///
    /// 与传统 IVF 不同，CrackIVF 不需要预先训练即可插入。
    /// 初始时所有向量放入一个全局分区，查询时逐步裂开。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim {
            return;
        }

        // 🟠-18.62: 重新 insert 同 id 时，先从旧分区 members 移除，防止该 id
        // 在多个分区中被重复评分 + centroid 计数虚高
        let previous_pid = self.find_partition_of(id);
        self.vectors.insert(id, vector);

        if !self.initialized {
            // 创建第一个分区，包含所有向量
            self.partitions.push(CrackPartition {
                centroid: vec![0.0; self.config.dim],
                members: vec![id],
            });
            self.initialized = true;
            // BATCH16-🔴-2: 审计报告指出第一个分区中心初始化为零向量后未更新。
            // 经源码核验：确实缺少 update_centroid(0)。修复：插入第一个向量后立即更新中心，
            // 使 centroid 从零向量变为该向量实际值，保证后续 nearest_partition 分配正确。
            self.update_centroid(0);
        } else {
            // 添加到最近的分区
            let vector_ref = match self.vectors.get(&id) {
                Some(v) => v,
                None => return, // 刚插入的向量不在 HashMap 中，不应发生
            };
            let cid = self.nearest_partition(vector_ref);
            // 🟠-18.62: 若 id 已在其他分区，先从旧分区移除
            if let Some(old_pid) = previous_pid {
                if old_pid != cid {
                    self.partitions[old_pid].members.retain(|&m| m != id);
                    self.update_centroid(old_pid);
                }
            }
            self.partitions[cid].members.push(id);
            // 更新中心
            self.update_centroid(cid);
        }
    }

    /// 🟠-18.62: 查找 id 当前所属的分区（用于 re-insert 时清理旧成员）
    fn find_partition_of(&self, id: VectorId) -> Option<usize> {
        self.partitions
            .iter()
            .position(|p| p.members.contains(&id))
    }

    /// 返回已插入向量数量
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// 返回当前分区数
    pub fn num_partitions(&self) -> usize {
        self.partitions.len()
    }

    /// 返回总查询次数
    pub fn query_count(&self) -> usize {
        self.query_count
    }

    /// 是否允许触发裂开（全局 `crack_all` 与分区级 `try_crack_partition` 共用）。
    ///
    /// BATCH16-🟡-10: `crack_threshold == 0` 表示不限制（默认，保持原行为）；
    /// `> 0` 时总向量数必须达到阈值才允许裂开，小数据集跳过自适应优化。
    pub(super) fn cracking_allowed(&self) -> bool {
        self.config.crack_threshold == 0 || self.vectors.len() >= self.config.crack_threshold
    }

    // ────────────────── 内部辅助 ──────────────────

    /// 找最近的分区
    pub(super) fn nearest_partition(&self, vector: &[f32]) -> usize {
        let mut best = 0;
        let mut best_dist = f32::MAX;
        for (i, p) in self.partitions.iter().enumerate() {
            let d = distance(vector, &p.centroid, self.config.metric);
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        best
    }

    /// 更新分区中心（均值）
    pub(super) fn update_centroid(&mut self, pid: usize) {
        let members = &self.partitions[pid].members;
        if members.is_empty() {
            return;
        }

        let dim = self.config.dim;
        let mut sum = vec![0.0f32; dim];
        for &vid in members {
            if let Some(vec) = self.vectors.get(&vid) {
                for j in 0..dim {
                    sum[j] += vec[j];
                }
            }
        }
        let n = members.len() as f32;
        for s in &mut sum {
            *s /= n;
        }
        self.partitions[pid].centroid = sum;
    }
}
