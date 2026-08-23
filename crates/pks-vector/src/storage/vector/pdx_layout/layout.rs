//! PDX 列式存储布局
//!
//! 实现成熟度: [Partial]
//!
//! 论文: PDX (SIGMOD 2025)
//! 将向量按维度垂直存储（类似 PAX 列存），实现维度剪枝距离计算和 SIMD 友好访问。

use serde::{Deserialize, Serialize};

/// PDX Block — 一个维度垂直存储块
///
/// 存储方式: [d0_v0, d0_v1, ..., d0_vN, d1_v0, d1_v1, ..., d1_vN, ...]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxBlock {
    /// 向量数量
    pub num_vectors: usize,
    /// 维度数
    pub dimensions: usize,
    /// 列式数据: dimensions × num_vectors (按维度连续存储)
    pub data: Vec<f32>,
    /// 向量 ID 列表
    pub ids: Vec<u64>,
}

impl PdxBlock {
    /// 创建新的空 Block
    ///
    /// 🟠-9 审计（已修复）：`dimensions * num_vectors` 原 unchecked 溢出 → debug panic / release 回绕。
    /// 现用 checked_mul + expect，溢出时带明确信息 panic，不产生畸形 allocation。
    pub fn new(num_vectors: usize, dimensions: usize) -> Self {
        let size = dimensions
            .checked_mul(num_vectors)
            .expect("PdxBlock::new: dimensions * num_vectors overflow");
        Self {
            num_vectors,
            dimensions,
            data: vec![0.0f32; size],
            ids: Vec::with_capacity(num_vectors),
        }
    }

    /// 从水平向量数组构建 PDX Block
    ///
    /// 所有向量维度必须一致，否则返回空 Block。
    pub fn from_vectors(vectors: &[(u64, Vec<f32>)]) -> Self {
        if vectors.is_empty() {
            return Self::new(0, 0);
        }
        let n = vectors.len();
        let d = vectors[0].1.len();

        // 验证所有向量维度一致（铁律：防御性校验）
        for (_, vec) in &vectors[1..] {
            if vec.len() != d {
                tracing::warn!(
                    "PdxBlock::from_vectors dimension mismatch: expected {}, got {}",
                    d,
                    vec.len()
                );
                return Self::new(0, d);
            }
        }

        let mut block = Self::new(n, d);
        block.ids = vectors.iter().map(|(id, _)| *id).collect();

        for (v_idx, (_, vec)) in vectors.iter().enumerate() {
            for (d_idx, &val) in vec.iter().enumerate() {
                block.data[d_idx * n + v_idx] = val;
            }
        }
        block
    }

    /// 获取第 v 个向量的第 d 维值
    #[inline]
    pub fn get(&self, d: usize, v: usize) -> f32 {
        self.try_get(d, v).unwrap_or(0.0)
    }

    /// 安全获取第 v 个向量的第 d 维值
    #[inline]
    pub fn try_get(&self, d: usize, v: usize) -> Option<f32> {
        if d >= self.dimensions || v >= self.num_vectors {
            tracing::warn!(
                d,
                v,
                dimensions = self.dimensions,
                num_vectors = self.num_vectors,
                "PdxBlock::try_get out of range"
            );
            return None;
        }
        self.data.get(d * self.num_vectors + v).copied()
    }

    /// 获取第 d 维的所有值（连续内存切片，SIMD 友好）
    #[inline]
    pub fn dimension_slice(&self, d: usize) -> &[f32] {
        self.try_dimension_slice(d).unwrap_or(&[])
    }

    /// 安全获取第 d 维的所有值（连续内存切片，SIMD 友好）
    #[inline]
    pub fn try_dimension_slice(&self, d: usize) -> Option<&[f32]> {
        if d >= self.dimensions {
            tracing::warn!(
                d,
                dimensions = self.dimensions,
                "PdxBlock::try_dimension_slice out of range"
            );
            return None;
        }
        let start = d.checked_mul(self.num_vectors)?;
        let end = start.checked_add(self.num_vectors)?;
        self.data.get(start..end)
    }
}

/// PDX 距离计算结果
#[derive(Debug, Clone)]
pub struct PdxDistanceResult {
    pub id: u64,
    pub distance: f32,
}

/// PDX 存储统计
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxStats {
    pub total_vectors: usize,
    pub dimensions: usize,
    pub block_count: usize,
    pub avg_block_size: f64,
    /// 方差最高的前 5 个维度索引
    pub top_variance_dims: Vec<usize>,
}

/// PDX 向量存储 — 列式向量搜索
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxStore {
    pub(crate) blocks: Vec<PdxBlock>,
    pub(crate) dimensions: usize,
    pub(crate) total_vectors: usize,
    pub(crate) dimension_order: Vec<usize>,
    pub(crate) dimension_variance: Vec<f32>,
    /// PDX1: Welford 持久化状态 — 每维度的 running mean
    #[serde(default)]
    pub(crate) welford_mean: Vec<f64>,
    /// PDX1: Welford 持久化状态 — 每维度的 M2 (sum of squared differences from mean)
    #[serde(default)]
    pub(crate) welford_m2: Vec<f64>,
    /// PDX1: Welford 持久化状态 — 每维度已处理的向量数
    #[serde(default)]
    pub(crate) welford_count: Vec<u64>,
}

impl PdxStore {
    /// 创建新的 PDX 存储
    pub fn new(dimensions: usize) -> Self {
        Self {
            blocks: Vec::new(),
            dimensions,
            total_vectors: 0,
            dimension_order: (0..dimensions).collect(),
            dimension_variance: vec![0.0; dimensions],
            welford_mean: vec![0.0; dimensions],
            welford_m2: vec![0.0; dimensions],
            welford_count: vec![0; dimensions],
        }
    }

    /// 批量插入向量到 PDX Block
    pub fn insert_batch(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() {
            return;
        }
        let block = PdxBlock::from_vectors(vectors);
        self.total_vectors += vectors.len();
        self.blocks.push(block);
        self.update_dimension_stats();
    }

    /// PDX1: 使用 Welford 算法增量更新维度方差，避免每次 insert_batch 全量重扫所有 block。
    ///
    /// 维护持久化的 running mean / M2 / count，每次 insert_batch 只需遍历新 block，
    /// O(new_vectors × dims) 而非 O(total × dims)。
    fn update_dimension_stats(&mut self) {
        let last_block = match self.blocks.last() {
            Some(b) => b,
            None => return,
        };

        // Welford 增量：直接使用持久化的 mean/M2/count，无需从 variance 反推
        for d in 0..self.dimensions {
            let slice = last_block.dimension_slice(d);
            for &v in slice {
                let n = self.welford_count[d] + 1;
                let delta = v as f64 - self.welford_mean[d];
                self.welford_mean[d] += delta / n as f64;
                self.welford_m2[d] += delta * (v as f64 - self.welford_mean[d]);
                self.welford_count[d] = n;
            }

            // 从持久化状态计算方差
            if self.welford_count[d] > 1 {
                self.dimension_variance[d] =
                    (self.welford_m2[d] / (self.welford_count[d] - 1) as f64).max(0.0) as f32;
            }
        }

        // 按方差降序排序维度
        let mut order: Vec<(usize, f32)> = self
            .dimension_variance
            .iter()
            .enumerate()
            .map(|(i, &v)| (i, v))
            .collect();
        order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        self.dimension_order = order.iter().map(|(i, _)| *i).collect();
    }

    pub fn len(&self) -> usize {
        self.total_vectors
    }
    pub fn is_empty(&self) -> bool {
        self.total_vectors == 0
    }
}
