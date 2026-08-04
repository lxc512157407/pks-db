//! CrackIVF 分区裂开与聚类模块
//!
//! 实现成熟度: [Partial]
//!
//! 实现自适应分区裂开（cracking）逻辑：
//! - try_crack_partition: 查询后尝试裂开被访问的分区
//! - crack_all: 初始全局裂开
//! - bisect_kmeans: k=2 的二分 k-means
//! - kmeans: 简易 k-means 聚类

use super::core::{CrackIvfIndex, CrackPartition};
use crate::storage::vector::distance::distance;

impl CrackIvfIndex {
    /// 尝试裂开分区（CrackIVF 核心操作）
    ///
    /// 条件：分区向量数 > split_threshold 且总分区数 < max_partitions
    /// 方法：用 k-means (k=2) 将分区一分为二
    pub(super) fn try_crack_partition(&mut self, pid: usize) {
        if self.partitions.len() >= self.config.max_partitions {
            return;
        }

        // M47 修复：用 std::mem::take 直接移动 members，避免 clone
        let members = std::mem::take(&mut self.partitions[pid].members);
        if members.len() < self.config.split_threshold * 2 {
            self.partitions[pid].members = members;
            return;
        }

        // 获取分区内的向量
        let vectors: Vec<&Vec<f32>> = members
            .iter()
            .filter_map(|vid| self.vectors.get(vid))
            .collect();
        if vectors.len() < 4 {
            // M47: 向量不足，恢复原分区
            self.partitions[pid].members = members;
            return;
        }

        // k=2 k-means 裂开
        let dim = self.config.dim;
        let (centroid_a, centroid_b) = self.bisect_kmeans(&vectors, dim);

        // 重新分配成员
        let mut group_a = Vec::new();
        let mut group_b = Vec::new();
        for &vid in &members {
            if let Some(vec) = self.vectors.get(&vid) {
                let da = distance(vec, &centroid_a, self.config.metric);
                let db = distance(vec, &centroid_b, self.config.metric);
                if da <= db {
                    group_a.push(vid);
                } else {
                    group_b.push(vid);
                }
            }
        }

        // 如果裂开无效（一边为空），恢复原分区
        if group_a.is_empty() || group_b.is_empty() {
            self.partitions[pid].members = members;
            return;
        }

        // 替换原分区为 group_a，新增 group_b
        self.partitions[pid] = CrackPartition {
            centroid: centroid_a,
            members: group_a,
        };
        self.partitions.push(CrackPartition {
            centroid: centroid_b,
            members: group_b,
        });
    }

    /// 初始裂开：将全局分区快速分成多个分区
    pub(super) fn crack_all(&mut self) {
        if self.vectors.is_empty() {
            return;
        }

        // 审计19 🟠-7 修复：split_threshold==0 时 `vectors.len()/0` → 整数除零 panic。
        // CrackIvfConfig.split_threshold 是 pub 字段（无构造器校验），用户误设 0 即触发。
        // 用 .max(1) 防 0；max(2) 已保证至少 2 个分区（保留原语义）。
        let safe_threshold = self.config.split_threshold.max(1);
        let target_partitions = self
            .config
            .max_partitions
            .min((self.vectors.len() / safe_threshold).max(2));

        // 收集所有向量和 ID
        let all_data: Vec<(crate::storage::vector::hnsw::VectorId, Vec<f32>)> = self
            .vectors
            .iter()
            .map(|(id, vec)| (*id, vec.clone()))
            .collect();
        let vectors_only: Vec<&Vec<f32>> = all_data.iter().map(|(_, v)| v).collect();

        // k-means 聚类
        let centroids = self.kmeans(&vectors_only, target_partitions, 5);

        // 分配到最近中心
        let mut new_partitions: Vec<CrackPartition> = centroids
            .iter()
            .map(|c| CrackPartition {
                centroid: c.clone(),
                members: Vec::new(),
            })
            .collect();

        for (id, vec) in &all_data {
            let mut best = 0;
            let mut best_dist = f32::MAX;
            for (i, c) in centroids.iter().enumerate() {
                let d = distance(vec, c, self.config.metric);
                if d < best_dist {
                    best_dist = d;
                    best = i;
                }
            }
            new_partitions[best].members.push(*id);
        }

        // 移除空分区
        self.partitions = new_partitions
            .into_iter()
            .filter(|p| !p.members.is_empty())
            .collect();
    }

    /// k=2 k-means（bisect k-means）
    ///
    /// 编排逻辑（满足铁律 3）：初始中心选择委托给 `find_farthest_pair`，
    /// 每轮迭代的指派与质心更新分别委托给 `accumulate_partition_sums` 与
    /// `average_centroid`，本函数只负责初始化与收敛控制。
    fn bisect_kmeans(&self, vectors: &[&Vec<f32>], dim: usize) -> (Vec<f32>, Vec<f32>) {
        // 用最远两点作为初始中心
        // L25 修复：跨步采样替代仅前 20 个向量，覆盖整个数据集范围
        let sample_count = vectors.len().min(20);
        let stride = (vectors.len() / sample_count).max(1);
        let (best_a, best_b) = self.find_farthest_pair(vectors, sample_count, stride);

        let mut centroid_a = vectors[best_a].clone();
        let mut centroid_b = vectors[best_b].clone();

        // 迭代 3 次（轻量级）
        for _ in 0..3 {
            let (sum_a, sum_b, count_a, count_b) =
                self.accumulate_partition_sums(vectors, dim, &centroid_a, &centroid_b);
            centroid_a = Self::average_centroid(&sum_a, count_a, &centroid_a);
            centroid_b = Self::average_centroid(&sum_b, count_b, &centroid_b);
        }

        (centroid_a, centroid_b)
    }

    /// 跨步采样找出距离最远的两个向量索引，作为 k-means 初始中心
    fn find_farthest_pair(
        &self,
        vectors: &[&Vec<f32>],
        sample_count: usize,
        stride: usize,
    ) -> (usize, usize) {
        let mut max_dist = 0.0f32;
        let mut best_a = 0;
        let mut best_b = 1;
        for i in 0..sample_count {
            for j in (i + 1)..sample_count {
                let vi = i * stride;
                let vj = j * stride;
                let d = distance(vectors[vi], vectors[vj], self.config.metric);
                if d > max_dist {
                    max_dist = d;
                    best_a = vi;
                    best_b = vj;
                }
            }
        }
        (best_a, best_b)
    }

    /// 单轮指派：将每个向量累加到距离更近的质心分组，返回两组的累加和与计数
    fn accumulate_partition_sums(
        &self,
        vectors: &[&Vec<f32>],
        dim: usize,
        centroid_a: &[f32],
        centroid_b: &[f32],
    ) -> (Vec<f32>, Vec<f32>, usize, usize) {
        let mut sum_a = vec![0.0f32; dim];
        let mut sum_b = vec![0.0f32; dim];
        let mut count_a = 0usize;
        let mut count_b = 0usize;
        for vec in vectors {
            let da = distance(vec, centroid_a, self.config.metric);
            let db = distance(vec, centroid_b, self.config.metric);
            if da <= db {
                for j in 0..dim {
                    sum_a[j] += vec[j];
                }
                count_a += 1;
            } else {
                for j in 0..dim {
                    sum_b[j] += vec[j];
                }
                count_b += 1;
            }
        }
        (sum_a, sum_b, count_a, count_b)
    }

    /// 计算质心平均值；分组为空时保留原质心避免退化
    fn average_centroid(sum: &[f32], count: usize, fallback: &[f32]) -> Vec<f32> {
        if count == 0 {
            return fallback.to_vec();
        }
        sum.iter().map(|s| s / count as f32).collect()
    }

    /// 简易 k-means
    ///
    /// 编排逻辑（满足铁律 3）：每轮迭代的指派与更新分别委托给
    /// `assign_to_nearest` 与 `update_centroids`，本函数做初始化与收敛控制。
    fn kmeans(&self, data: &[&Vec<f32>], k: usize, max_iters: usize) -> Vec<Vec<f32>> {
        let dim = self.config.dim;
        let n = data.len().min(k * 2);
        if n == 0 || data.is_empty() {
            return vec![vec![0.0; dim]; k];
        }

        // stride 采样初始化
        let step = data.len() / k;
        let mut centroids: Vec<Vec<f32>> = (0..k)
            .map(|i| data[(i * step).min(data.len() - 1)].clone())
            .collect();

        for _ in 0..max_iters {
            // 指派：每个点累加到最近质心的 sum/计数。
            let (sums, counts) = self.assign_to_nearest(data, &centroids, k, dim);
            // 更新质心；返回是否仍变化。
            if !update_centroids(&mut centroids, &sums, &counts, dim) {
                break;
            }
        }

        centroids
    }

    /// 一轮指派：对每个数据点找最近质心，累加其向量到 sums、计数到 counts。
    fn assign_to_nearest(
        &self,
        data: &[&Vec<f32>],
        centroids: &[Vec<f32>],
        k: usize,
        dim: usize,
    ) -> (Vec<Vec<f32>>, Vec<usize>) {
        let mut sums = vec![vec![0.0f32; dim]; k];
        let mut counts = vec![0usize; k];
        for vec in data {
            // 找最近质心（线性扫描，k 通常很小）。
            let best = nearest_centroid(vec, centroids, self.config.metric);
            for j in 0..dim {
                sums[best][j] += vec[j];
            }
            counts[best] += 1;
        }
        (sums, counts)
    }
}

/// 找距 `vec` 最近的质心索引。
fn nearest_centroid(
    vec: &[f32],
    centroids: &[Vec<f32>],
    metric: crate::storage::vector::distance::DistanceMetric,
) -> usize {
    let mut best = 0;
    let mut best_dist = f32::MAX;
    for (i, c) in centroids.iter().enumerate() {
        let d = distance(vec, c, metric);
        if d < best_dist {
            best_dist = d;
            best = i;
        }
    }
    best
}

/// 用 sums/counts 更新质心，返回本轮是否有质心变化。
fn update_centroids(
    centroids: &mut [Vec<f32>],
    sums: &[Vec<f32>],
    counts: &[usize],
    dim: usize,
) -> bool {
    let mut changed = false;
    for i in 0..centroids.len() {
        // 空簇保留原质心（避免 0 除）。
        if counts[i] == 0 {
            continue;
        }
        for j in 0..dim {
            let new_val = sums[i][j] / counts[i] as f32;
            if (centroids[i][j] - new_val).abs() > 1e-6 {
                changed = true;
            }
            centroids[i][j] = new_val;
        }
    }
    changed
}
