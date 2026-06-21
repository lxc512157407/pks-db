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
            splittable: false,
        };
        self.partitions.push(CrackPartition {
            centroid: centroid_b,
            members: group_b,
            splittable: false,
        });
    }

    /// 初始裂开：将全局分区快速分成多个分区
    pub(super) fn crack_all(&mut self) {
        if self.vectors.is_empty() {
            return;
        }

        let target_partitions = self
            .config
            .max_partitions
            .min((self.vectors.len() / self.config.split_threshold).max(2));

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
                splittable: false,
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
    fn bisect_kmeans(&self, vectors: &[&Vec<f32>], dim: usize) -> (Vec<f32>, Vec<f32>) {
        // 用最远两点作为初始中心
        // L25 修复：跨步采样替代仅前 20 个向量，覆盖整个数据集范围
        let sample_count = vectors.len().min(20);
        let stride = (vectors.len() / sample_count).max(1);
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

        let mut centroid_a = vectors[best_a].clone();
        let mut centroid_b = vectors[best_b].clone();

        // 迭代 3 次（轻量级）
        for _ in 0..3 {
            let mut sum_a = vec![0.0f32; dim];
            let mut sum_b = vec![0.0f32; dim];
            let mut count_a = 0usize;
            let mut count_b = 0usize;

            for vec in vectors {
                let da = distance(vec, &centroid_a, self.config.metric);
                let db = distance(vec, &centroid_b, self.config.metric);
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

            if count_a > 0 {
                for j in 0..dim {
                    centroid_a[j] = sum_a[j] / count_a as f32;
                }
            }
            if count_b > 0 {
                for j in 0..dim {
                    centroid_b[j] = sum_b[j] / count_b as f32;
                }
            }
        }

        (centroid_a, centroid_b)
    }

    /// 简易 k-means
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
            let mut sums = vec![vec![0.0f32; dim]; k];
            let mut counts = vec![0usize; k];

            for vec in data {
                let mut best = 0;
                let mut best_dist = f32::MAX;
                for (i, c) in centroids.iter().enumerate() {
                    let d = distance(vec, c, self.config.metric);
                    if d < best_dist {
                        best_dist = d;
                        best = i;
                    }
                }
                for j in 0..dim {
                    sums[best][j] += vec[j];
                }
                counts[best] += 1;
            }

            let mut changed = false;
            for i in 0..k {
                if counts[i] > 0 {
                    for j in 0..dim {
                        let new_val = sums[i][j] / counts[i] as f32;
                        if (centroids[i][j] - new_val).abs() > 1e-6 {
                            changed = true;
                        }
                        centroids[i][j] = new_val;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        centroids
    }
}
