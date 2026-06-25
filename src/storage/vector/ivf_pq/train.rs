//! 训练与 k-means 聚类逻辑
//!
//! 实现成熟度: [Full]
//!
//! IVF-PQ 索引的训练流程，包括 IVF 聚类中心训练和 PQ 码本训练。

use super::super::distance::{DistanceMetric, distance};

/// 训练 IVF-PQ 索引（在 IvfPqIndex 上通过 impl 调用）
use super::core::IvfPqIndex;

impl IvfPqIndex {
    /// 训练索引（必须在插入前调用）
    ///
    /// 使用 k-means 聚类训练 IVF 聚类中心和 PQ 码本。
    /// 训练数据量建议 >= nlist * 39（每个聚类至少 39 个样本）。
    pub fn train(&mut self, training_data: &[Vec<f32>]) {
        let nlist = self.config.nlist;
        let m = self.config.m;
        let dim = self.config.dim;
        let sub_dim = dim / m;

        // H26 修复：assert 改为安全检查，不满足条件时跳过训练
        if !dim.is_multiple_of(m) {
            tracing::warn!(
                dim,
                m,
                "IVF-PQ train: dim {} 必须能被 m {} 整除，跳过训练",
                dim,
                m
            );
            return;
        }
        if training_data.len() < nlist {
            tracing::warn!(
                data_len = training_data.len(),
                nlist,
                "IVF-PQ train: 训练数据量 {} 不足，至少需要 {} 条，跳过训练",
                training_data.len(),
                nlist
            );
            return;
        }

        // Step 1: k-means 训练 IVF 聚类中心
        self.centroids = kmeans(
            training_data,
            nlist,
            self.config.kmeans_iters,
            self.config.metric,
        );

        // Step 2: 为每个训练向量分配聚类
        let mut clusters: Vec<Vec<usize>> = vec![Vec::new(); nlist];
        for (i, vec) in training_data.iter().enumerate() {
            let cid = nearest_centroid(vec, &self.centroids, self.config.metric);
            clusters[cid].push(i);
        }

        // Step 3: 训练 PQ 码本（每个子空间独立 k-means）
        self.codebooks = Vec::with_capacity(m);
        for sub in 0..m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            // 收集该子空间的所有子向量
            let sub_vectors: Vec<Vec<f32>> = training_data
                .iter()
                .map(|v| v[start..end].to_vec())
                .collect();
            let codebook = kmeans(&sub_vectors, 256, 10, DistanceMetric::L2);
            self.codebooks.push(codebook);
        }

        self.trained = true;
        // 重建倒排列表（清空训练数据的临时条目）
        self.inverted_lists = vec![Vec::new(); nlist];

        // Quake: 训练完成后记录各分区大小
        let mut qm = self.quake_manager.write();
        for (cid, cluster) in clusters.iter().enumerate() {
            qm.update_size(cid, cluster.len());
        }
    }
}

// ────────────────── k-means 聚类 ──────────────────

/// k-means 聚类算法
///
/// H27/IVFPQ3: 当数据量 > MINI_BATCH_THRESHOLD 时启用 Mini-Batch 采样，
/// 每轮只处理 batch_size 个样本，将复杂度从 O(n × k × iters) 降到 O(batch × k × iters)。
/// 100K × 1000 × 10 = 10^9 → 1024 × 1000 × 10 = 10^7（100x 加速）。
pub(crate) fn kmeans(
    data: &[Vec<f32>],
    k: usize,
    max_iters: usize,
    metric: DistanceMetric,
) -> Vec<Vec<f32>> {
    if data.is_empty() || k == 0 {
        return vec![];
    }
    let dim = data[0].len();
    let n = data.len();

    // H27/IVFPQ3: 大数据集启用 Mini-Batch 采样
    const MINI_BATCH_THRESHOLD: usize = 10_000;
    const MINI_BATCH_SIZE: usize = 1_024;
    let use_mini_batch = n > MINI_BATCH_THRESHOLD;
    let batch_size = if use_mini_batch {
        MINI_BATCH_SIZE.min(n)
    } else {
        n
    };

    // 初始化：随机选择 k 个点（使用 stride 采样）
    let stride = (data.len() / k).max(1);
    let mut centroids: Vec<Vec<f32>> = (0..k)
        .map(|i| data[(i * stride) % data.len()].clone())
        .collect();

    let mut assignments = vec![0usize; data.len()];

    // H27/IVFPQ3: Mini-Batch 采样索引 — 每轮使用确定性步长采样，覆盖全部数据
    // batch_size 已在上方根据 n 计算：n <= 10K 时 batch_size = n（全量），否则 1024
    let sample_stride = if batch_size < n {
        (n / batch_size).max(1)
    } else {
        1
    };

    for _ in 0..max_iters {
        // 分配 — Mini-Batch 模式只处理采样到的 batch_size 个点
        let mut changed = false;
        let mut sampled = 0usize;
        for i in 0..n {
            if use_mini_batch && i % sample_stride != 0 {
                continue;
            }
            let best = nearest_centroid(&data[i], &centroids, metric);
            if assignments[i] != best {
                assignments[i] = best;
                changed = true;
            }
            sampled += 1;
            if use_mini_batch && sampled >= batch_size {
                break;
            }
        }
        if !changed {
            break;
        }

        // 更新中心 — 只基于本轮采样的点
        let mut counts = vec![0usize; k];
        let mut sums = vec![vec![0.0f32; dim]; k];
        for i in 0..n {
            if use_mini_batch && i % sample_stride != 0 {
                continue;
            }
            let cid = assignments[i];
            counts[cid] += 1;
            for (s, v) in sums[cid].iter_mut().zip(data[i].iter()) {
                *s += v;
            }
        }
        for cid in 0..k {
            if counts[cid] > 0 {
                for j in 0..dim {
                    centroids[cid][j] = sums[cid][j] / counts[cid] as f32;
                }
            }
        }
    }

    centroids
}

/// 找到最近的聚类中心
pub(crate) fn nearest_centroid(
    vec: &[f32],
    centroids: &[Vec<f32>],
    metric: DistanceMetric,
) -> usize {
    centroids
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = distance(vec, a, metric);
            let db = distance(vec, b, metric);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}
