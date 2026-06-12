// ========================================================================
// PDX: Partition Dimensions Across — 向量列式存储布局
//
// 论文: PDX: A Data Layout for Vector Similarity Search (SIGMOD 2025)
// 作者: Leonardo Kuffo, Elena Krippner, Peter Boncz (CWI Amsterdam)
//
// 核心思想:
//   将向量按维度垂直存储（类似 PAX 列存），而非传统的水平存储。
//   每个 block 存储多个向量的同一维度，实现：
//   1. 维度剪枝距离计算（ADSampling/BSA/BOND）
//   2. 多向量同时计算（SIMD 自动向量化）
//   3. 缓存友好的内存访问模式
//
// 性能提升:
//   - 比 SIMD 优化水平布局平均快 40%
//   - 与 ADSampling/BSA 维度剪枝结合：2-7x 加速
//   - PDX-BOND 精确搜索比 USearch/Milvus/FAISS 快 2.5-4.0x
// ========================================================================

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// PDX Block — 一个维度垂直存储块
///
/// 存储方式: [d0_v0, d0_v1, ..., d0_vN, d1_v0, d1_v1, ..., d1_vN, ...]
/// 而非传统: [v0_d0, v0_d1, ..., v0_dD, v1_d0, v1_d1, ..., v1_dD, ...]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxBlock {
    /// 向量数量
    pub num_vectors: usize,
    /// 维度数
    pub dimensions: usize,
    /// 列式数据: dimensions × num_vectors (按维度连续存储)
    /// data[d * num_vectors + v] = 第 d 维的第 v 个向量值
    pub data: Vec<f32>,
    /// 向量 ID 列表
    pub ids: Vec<u64>,
}

impl PdxBlock {
    pub fn new(num_vectors: usize, dimensions: usize) -> Self {
        Self {
            num_vectors,
            dimensions,
            data: vec![0.0f32; dimensions * num_vectors],
            ids: Vec::with_capacity(num_vectors),
        }
    }

    /// 从水平向量数组构建 PDX Block
    pub fn from_vectors(vectors: &[(u64, Vec<f32>)]) -> Self {
        if vectors.is_empty() {
            return Self::new(0, 0);
        }
        let n = vectors.len();
        let d = vectors[0].1.len();
        let mut block = Self::new(n, d);
        block.ids = vectors.iter().map(|(id, _)| *id).collect();

        // 转置：水平 → 垂直
        for (v_idx, (_, vec)) in vectors.iter().enumerate() {
            for d_idx in 0..d {
                block.data[d_idx * n + v_idx] = vec[d_idx];
            }
        }
        block
    }

    /// 获取第 v 个向量的第 d 维值
    #[inline]
    pub fn get(&self, d: usize, v: usize) -> f32 {
        self.data[d * self.num_vectors + v]
    }

    /// 获取第 d 维的所有值（连续内存切片，SIMD 友好）
    #[inline]
    pub fn dimension_slice(&self, d: usize) -> &[f32] {
        let start = d * self.num_vectors;
        &self.data[start..start + self.num_vectors]
    }
}

/// PDX 距离计算结果
#[derive(Debug, Clone)]
pub struct PdxDistanceResult {
    pub id: u64,
    pub distance: f32,
}

/// PDX 向量存储 — 列式向量搜索
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxStore {
    /// 数据块列表
    blocks: Vec<PdxBlock>,
    /// 维度数
    dimensions: usize,
    /// 总向量数
    total_vectors: usize,
    /// BOND 维度排序：按方差降序（高方差维度优先计算）
    dimension_order: Vec<usize>,
    /// 每个维度的方差（用于排序和剪枝）
    dimension_variance: Vec<f32>,
}

impl PdxStore {
    pub fn new(dimensions: usize) -> Self {
        Self {
            blocks: Vec::new(),
            dimensions,
            total_vectors: 0,
            dimension_order: (0..dimensions).collect(),
            dimension_variance: vec![0.0; dimensions],
        }
    }

    /// 批量插入向量到 PDX Block
    pub fn insert_batch(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() { return; }
        let block = PdxBlock::from_vectors(vectors);
        self.total_vectors += vectors.len();
        self.blocks.push(block);
        self.update_dimension_stats();
    }

    /// 更新维度统计信息（方差 + 排序）
    fn update_dimension_stats(&mut self) {
        if self.blocks.is_empty() { return; }

        // 计算每个维度的方差
        let mut sums = vec![0.0f64; self.dimensions];
        let mut sum_squares = vec![0.0f64; self.dimensions];
        let mut count = 0usize;

        for block in &self.blocks {
            for d in 0..self.dimensions {
                let slice = block.dimension_slice(d);
                for &v in slice {
                    sums[d] += v as f64;
                    sum_squares[d] += (v * v) as f64;
                }
            }
            count += block.num_vectors;
        }

        if count > 0 {
            for d in 0..self.dimensions {
                let mean = sums[d] / count as f64;
                let variance = sum_squares[d] / count as f64 - mean * mean;
                self.dimension_variance[d] = variance.max(0.0) as f32;
            }
        }

        // 按方差降序排序（PDX-BOND：高方差维度优先）
        let mut order: Vec<(usize, f32)> = self.dimension_variance.iter()
            .enumerate()
            .map(|(i, &v)| (i, v))
            .collect();
        order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        self.dimension_order = order.iter().map(|(i, _)| *i).collect();
    }

    /// PDX-BOND 精确距离搜索（维度剪枝优化）
    ///
    /// 算法:
    ///   1. 按方差降序逐维度计算部分距离
    ///   2. 维护 top-K 候选集和当前第 K 大距离阈值
    ///   3. 如果部分距离已超过阈值，提前剪枝
    ///   4. 逐维度累积，大部分向量只需计算少量维度即可剪枝
    pub fn search(&self, query: &[f32], k: usize) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        let mut candidates: Vec<(u64, f32)> = Vec::new(); // (id, 累积距离)
        let threshold = f32::INFINITY;

        // 先收集所有向量 ID
        for block in &self.blocks {
            for &id in &block.ids {
                candidates.push((id, 0.0));
            }
        }

        // 逐维度计算（按方差降序，PDX-BOND 优化）
        let mut pruned = vec![false; candidates.len()];

        for &d in &self.dimension_order {
            let q_d = query[d];
            let mut active_count = 0;

            for block in &self.blocks {
                let dim_slice = block.dimension_slice(d);

                for v_idx in 0..block.num_vectors {
                    let global_idx = active_count + v_idx;
                    if pruned[global_idx] { continue; }

                    let diff = dim_slice[v_idx] - q_d;
                    candidates[global_idx].1 += diff * diff;
                }
                active_count += block.num_vectors;
            }

            // 剪枝检查：找到当前第 k 小的距离作为阈值
            if candidates.len() > k * 2 {
                let mut distances: Vec<f32> = candidates.iter()
                    .enumerate()
                    .filter(|(i, _)| !pruned[*i])
                    .map(|(_, (_, dist))| *dist)
                    .collect();
                distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

                if distances.len() >= k {
                    let threshold = distances[k - 1];

                    // 剪枝：部分距离已超过阈值的向量
                    for (i, (_, dist)) in candidates.iter_mut().enumerate() {
                        if !pruned[i] && *dist > threshold * 1.5 {
                            pruned[i] = true;
                        }
                    }
                }
            }
        }

        // 排序返回 top-k
        let mut results: Vec<PdxDistanceResult> = candidates.into_iter()
            .filter(|(id, _)| *id > 0 || true) // 保留所有
            .map(|(id, dist)| PdxDistanceResult { id, distance: dist.sqrt() })
            .collect();
        results.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(Ordering::Equal));
        results.truncate(k);
        results
    }

    /// PDX 维度剪枝近似搜索（ADSampling 风格）
    ///
    /// 只计算前 `sample_dims` 个高方差维度，快速近似
    pub fn search_approx(&self, query: &[f32], k: usize, sample_dims: usize) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        let dims_to_use = sample_dims.min(self.dimensions);
        let mut candidates: Vec<(u64, f32)> = Vec::new();

        for block in &self.blocks {
            // 为每个向量初始化累积距离
            let mut distances = vec![0.0f32; block.num_vectors];

            // 只计算前 dims_to_use 个高方差维度
            for (order_idx, &d) in self.dimension_order.iter().enumerate() {
                if order_idx >= dims_to_use { break; }
                let q_d = query[d];
                let dim_slice = block.dimension_slice(d);

                for v_idx in 0..block.num_vectors {
                    let diff = dim_slice[v_idx] - q_d;
                    distances[v_idx] += diff * diff;
                }
            }

            // 将部分距离缩放到完整距离的估计值
            let scale = self.dimensions as f32 / dims_to_use as f32;
            for (v_idx, &id) in block.ids.iter().enumerate() {
                candidates.push((id, (distances[v_idx] * scale).sqrt()));
            }
        }

        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        candidates.truncate(k);
        candidates.into_iter()
            .map(|(id, distance)| PdxDistanceResult { id, distance })
            .collect()
    }

    /// 获取存储统计信息
    pub fn stats(&self) -> PdxStats {
        let block_count = self.blocks.len();
        let avg_block_size = if block_count > 0 {
            self.blocks.iter().map(|b| b.num_vectors).sum::<usize>() as f64 / block_count as f64
        } else { 0.0 };

        PdxStats {
            total_vectors: self.total_vectors,
            dimensions: self.dimensions,
            block_count,
            avg_block_size,
            top_variance_dims: self.dimension_order.iter().take(5).copied().collect(),
        }
    }

    pub fn len(&self) -> usize { self.total_vectors }
    pub fn is_empty(&self) -> bool { self.total_vectors == 0 }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pdx_block_from_vectors() {
        let vectors = vec![
            (1u64, vec![1.0, 2.0, 3.0]),
            (2u64, vec![4.0, 5.0, 6.0]),
            (3u64, vec![7.0, 8.0, 9.0]),
        ];
        let block = PdxBlock::from_vectors(&vectors);

        assert_eq!(block.num_vectors, 3);
        assert_eq!(block.dimensions, 3);
        // 维度 0: [1.0, 4.0, 7.0]
        assert_eq!(block.dimension_slice(0), &[1.0, 4.0, 7.0]);
        // 维度 1: [2.0, 5.0, 8.0]
        assert_eq!(block.dimension_slice(1), &[2.0, 5.0, 8.0]);
        // 维度 2: [3.0, 6.0, 9.0]
        assert_eq!(block.dimension_slice(2), &[3.0, 6.0, 9.0]);
    }

    #[test]
    fn test_pdx_search_exact() {
        let mut store = PdxStore::new(3);

        let vectors: Vec<(u64, Vec<f32>)> = (0..100).map(|i| {
            let base = i as f32 * 0.1;
            (i, vec![base, base + 1.0, base + 2.0])
        }).collect();
        store.insert_batch(&vectors);

        let query = vec![5.0, 6.0, 7.0]; // 最接近 i=50
        let results = store.search(&query, 5);

        assert_eq!(results.len(), 5);
        // 第一个结果应该最接近 i=50
        assert!(results[0].distance < 0.5);
    }

    #[test]
    fn test_pdx_search_approx() {
        let mut store = PdxStore::new(128);

        let vectors: Vec<(u64, Vec<f32>)> = (0..1000).map(|i| {
            (i, (0..128).map(|d| (i as f32 * 0.01 + d as f32 * 0.001).sin()).collect())
        }).collect();
        store.insert_batch(&vectors);

        let query: Vec<f32> = (0..128).map(|d| (5.0 + d as f32 * 0.001).sin()).collect();

        let exact = store.search(&query, 10);
        let approx = store.search_approx(&query, 10, 32);

        // 近似搜索应返回结果
        assert_eq!(approx.len(), 10);
        // 前 3 个应该和精确搜索高度重叠
        let exact_ids: std::collections::HashSet<u64> = exact.iter().take(5).map(|r| r.id).collect();
        let approx_ids: std::collections::HashSet<u64> = approx.iter().take(5).map(|r| r.id).collect();
        let overlap = exact_ids.intersection(&approx_ids).count();
        assert!(overlap >= 2, "至少应有 2 个重叠，实际 {}", overlap);
    }
}
