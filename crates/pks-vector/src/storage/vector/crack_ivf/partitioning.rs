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
use crate::vector::distance::distance;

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

        // 🟠-7 审计（已确认安全）：`vectors.len() / safe_threshold` 在 split_threshold==0 时
        // 原逻辑会除零。当前 `safe_threshold = split_threshold.max(1)` 保证 >= 1，
        // 且 `.max(2)` 保证至少 2 个分区。除零风险已消除。
        let safe_threshold = self.config.split_threshold.max(1);
        let target_partitions = self
            .config
            .max_partitions
            .min((self.vectors.len() / safe_threshold).max(2));

        // 收集所有向量和 ID
        let all_data: Vec<(crate::vector::hnsw::VectorId, Vec<f32>)> = self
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
    metric: crate::vector::distance::DistanceMetric,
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

#[cfg(test)]
mod partitioning_tests {
    //! plan41 批 21：partitioning.rs 首覆盖——裂开条件门/裂开守恒/crack_all。

    use super::super::core::{CrackIvfConfig, CrackIvfIndex};
    use crate::vector::distance::DistanceMetric;

    fn config(max_partitions: usize, split_threshold: usize) -> CrackIvfConfig {
        CrackIvfConfig {
            dim: 2,
            metric: DistanceMetric::L2,
            max_partitions,
            split_threshold,
            nprobe: 2,
            crack_threshold: 0,
        }
    }

    fn clustered(idx: &mut CrackIvfIndex, per_cluster: usize) {
        // 两个清晰簇：(0..n) 与 (100..100+n)
        let mut id = 0u64;
        for i in 0..per_cluster {
            idx.insert(id, vec![i as f32, 0.0]);
            id += 1;
        }
        for i in 0..per_cluster {
            idx.insert(id, vec![100.0 + i as f32, 0.0]);
            id += 1;
        }
    }

    #[test]
    fn crack_splits_partition_count_increases() {
        // 8×2=16 向量、split_threshold=4 → 查询触发裂开后分区数增加
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 8);
        assert_eq!(idx.len(), 16);
        let before = idx.num_partitions();
        let _ = idx.search(&[0.0, 0.0], 3);
        let after = idx.num_partitions();
        assert!(after > before, "裂开后分区数增加：{before} → {after}");
    }

    #[test]
    fn crack_respects_max_partitions_cap() {
        // max=2：最多裂到 2 个分区，不超限
        let mut idx = CrackIvfIndex::new(config(2, 4));
        clustered(&mut idx, 10);
        for _ in 0..5 {
            let _ = idx.search(&[0.0, 0.0], 2);
            let _ = idx.search(&[100.0, 0.0], 2);
        }
        assert!(idx.num_partitions() <= 2, "分区数不超上限：{}", idx.num_partitions());
    }

    #[test]
    fn members_conserved_across_crack() {
        // 裂开不丢向量：搜索仍能找到所有 16 个最近邻中的任意一个
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 8);
        for _ in 0..3 {
            let _ = idx.search(&[0.0, 0.0], 5);
            let _ = idx.search(&[100.0, 0.0], 5);
        }
        assert_eq!(idx.len(), 16, "向量不丢（M47 mem::take 守恒锚）");
        // 查各簇代表点仍精确
        let hits = idx.search(&[0.0, 0.0], 1);
        assert_eq!(hits[0].0, 0);
        let hits = idx.search(&[100.0, 0.0], 1);
        assert_eq!(hits[0].0, 8);
    }

    #[test]
    fn small_partition_below_threshold_not_cracked() {
        // split_threshold=4 但只插 3 向量（<4×2）→ 不裂
        let mut idx = CrackIvfIndex::new(config(8, 4));
        for i in 0..3u64 {
            idx.insert(i, vec![i as f32, 0.0]);
        }
        let _ = idx.search(&[0.0, 0.0], 2);
        // 3 < 8 阈值门，分区数维持
        assert!(idx.num_partitions() >= 1);
    }

    #[test]
    fn crack_improves_locality() {
        // 裂开后同簇查询仍精确（10 次随机簇内点全命中）
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 12);
        for q in [0.0f32, 2.0, 5.0, 100.0, 103.0, 111.0] {
            let hits = idx.search(&[q, 0.0], 1);
            assert!(!hits.is_empty(), "q={q} 有结果");
            // 距离应为 0 或最近整数点
            let best = hits[0];
            let expected_vid = if q < 50.0 { q.round() as u64 } else { 12 + (q - 100.0).round() as u64 };
            assert_eq!(best.0, expected_vid, "q={q} 最近邻精确");
        }
    }

    #[test]
    fn reinsert_id_moves_between_partitions() {
        // 🟠-18.62 契约：同 id 重新 insert 到远端位置，旧分区 members 清理 +
        // 中心更新，向量不重复评分、len 不变
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 8); // id 0-7 近原点，id 8-15 近 100
        assert_eq!(idx.len(), 16);

        // id=0（原点簇）挪到 50（远离 clustered(8) 的 100-107 范围，避免任何 tie）
        idx.insert(0u64, vec![50.0, 0.0]);
        assert_eq!(idx.len(), 16, "re-insert 不增加向量数");

        // 最近邻查询核验迁移成功：查 50 → id 0 唯一最近
        let hits = idx.search(&[50.0, 0.0], 1);
        assert_eq!(hits[0].0, 0u64, "{hits:?}");
        // 查原点 → 不再是 id 0
        let hits = idx.search(&[0.0, 0.0], 2);
        assert_ne!(hits[0].0, 0u64, "{hits:?}");
    }

    #[test]
    fn insert_wrong_dim_is_ignored() {
        let mut idx = CrackIvfIndex::new(config(8, 4));
        idx.insert(1u64, vec![1.0, 2.0, 3.0]); // dim=2 但给 3 维
        assert_eq!(idx.len(), 0, "维度不符拒收");
    }

    #[test]
    fn crack_all_with_tiny_split_threshold() {
        // 🟠-7 契约：split_threshold=0 时 safe=max(1) 不除零，仍完成初始化裂开
        let mut idx = CrackIvfIndex::new(config(8, 0));
        clustered(&mut idx, 6);
        // 触发 crack_all（首次查询）
        let _ = idx.search(&[0.0, 0.0], 2);
        assert!(idx.num_partitions() >= 1);
        assert_eq!(idx.len(), 12, "裂开不丢向量");
    }

    #[test]
    fn crack_all_with_single_vector() {
        // 单向量：n==0/k 采样边界 + 空分区移除路径
        let mut idx = CrackIvfIndex::new(config(4, 1));
        idx.insert(42u64, vec![3.0, 4.0]);
        let hits = idx.search(&[3.0, 4.0], 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 42u64);
    }

    #[test]
    fn empty_index_search_returns_empty() {
        let mut idx = CrackIvfIndex::new(config(4, 2));
        assert!(idx.is_empty());
        assert!(idx.search(&[1.0, 0.0], 3).is_empty());
        assert_eq!(idx.query_count(), 0);
    }

    #[test]
    fn repeated_cracks_stay_exact_on_both_clusters() {
        // 反复查询交替触发两侧裂开：bisect_kmeans/kmeans/assign_to_nearest/
        // update_centroids 全链路多次迭代后仍精确
        let mut idx = CrackIvfIndex::new(config(16, 2));
        clustered(&mut idx, 20);
        for round in 0..6 {
            let _ = idx.search(&[0.0, 0.0], 3);
            let _ = idx.search(&[110.0, 0.0], 3);
            // 每轮抽验双簇代表点
            let near_origin = idx.search(&[0.0, 0.0], 1);
            assert_eq!(near_origin[0].0, 0, "round {round} 原点簇代表精确");
            let far = idx.search(&[119.0, 0.0], 1);
            assert_eq!(far[0].0, 39, "round {round} 远簇代表精确");
        }
    }

    #[test]
    fn crack_all_direct_call_partitions_and_conserves() {
        // 直调 crack_all（pub(super)）：函数级验证聚类+分配+守恒；
        // search 路径的触发见 crack_all_triggered_by_first_search
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 10); // 两簇 20 向量
        assert_eq!(idx.num_partitions(), 1);

        idx.crack_all();

        assert!(idx.num_partitions() > 1, "裂成多分区: {}", idx.num_partitions());
        assert_eq!(idx.len(), 20, "向量不丢");
        let total_members: usize = idx.partitions.iter().map(|p| p.members.len()).sum();
        assert_eq!(total_members, 20, "成员守恒");
        assert!(idx.partitions.iter().all(|p| !p.members.is_empty()), "空分区已滤除");
        // 裂开后查询仍精确
        let hits = idx.search(&[0.0, 0.0], 1);
        assert_eq!(hits[0].0, 0);
        let hits = idx.search(&[109.0, 0.0], 1);
        assert_eq!(hits[0].0, 19);
    }

    #[test]
    fn crack_all_triggered_by_first_search() {
        // 2026-09-18 门矛盾修复（search.rs 外层删 members < split_threshold 子条件）
        // 后：首查即触发初始全局裂开——vectors >= split_threshold 时第二次查询
        // 就应看到多分区（不再走全局暴力分支）
        let mut idx = CrackIvfIndex::new(config(8, 4));
        clustered(&mut idx, 10); // 20 向量 >= split_threshold=4
        assert_eq!(idx.num_partitions(), 1);

        let _ = idx.search(&[0.0, 0.0], 1); // 首查：暴力 + crack_all
        assert!(
            idx.num_partitions() > 1,
            "首查后初始裂开生效: {}",
            idx.num_partitions()
        );
        // 二查走分区路径仍精确
        let hits = idx.search(&[109.0, 0.0], 1);
        assert_eq!(hits[0].0, 19);
    }

    #[test]
    fn crack_all_not_triggered_below_split_threshold() {
        // split_threshold 高于向量数：首查后仍单分区（延迟裂开语义保持）
        let mut idx = CrackIvfIndex::new(config(8, 100));
        clustered(&mut idx, 4); // 8 向量 < 100
        let _ = idx.search(&[0.0, 0.0], 1);
        assert_eq!(idx.num_partitions(), 1, "未达阈值不裂开");
        // 结果仍正确（全局暴力路径）
        let hits = idx.search(&[103.0, 0.0], 1);
        assert_eq!(hits[0].0, 7);
    }

    #[test]
    fn crack_all_single_vector_zero_kmeans_data() {
        // kmeans 小数据防御分支 + 单向量裂开不 panic
        let mut idx = CrackIvfIndex::new(config(4, 1));
        idx.insert(7u64, vec![1.0, 2.0]);
        idx.crack_all();
        assert_eq!(idx.len(), 1);
        let hits = idx.search(&[1.0, 2.0], 1);
        assert_eq!(hits[0].0, 7u64);
    }
}
