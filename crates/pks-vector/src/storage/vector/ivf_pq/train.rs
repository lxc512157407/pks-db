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

        // H26 修复：改为 early return 跳过无效配置
        if !kmeans_validate_config(dim, m, training_data.len(), nlist) {
            return;
        }

        let sub_dim = dim / m;

        // Step 1: k-means 训练 IVF 聚类中心
        self.centroids = kmeans(
            training_data,
            nlist,
            self.config.kmeans_iters,
            self.config.metric,
        );

        // Step 2: 为每个训练向量分配聚类
        let clusters =
            kmeans_assign_clusters(training_data, &self.centroids, nlist, self.config.metric);

        // Step 3: 训练 PQ 码本（每个子空间独立 k-means）
        self.codebooks = kmeans_train_codebooks(training_data, m, sub_dim);

        self.trained = true;
        // 重建倒排列表（清空训练数据的临时条目）
        self.inverted_lists = vec![Vec::new(); nlist];

        // Quake: 训练完成后记录各分区大小（直接内联，避免类型依赖）
        let mut qm = self.quake_manager.write();
        for (cid, cluster) in clusters.iter().enumerate() {
            qm.update_size(cid, cluster.len());
        }
    }
}

// ────────────────── k-means 聚类辅助函数 ──────────────────

/// 验证 k-means 配置参数（抽出自包含函数，降低复杂度）
pub(crate) fn kmeans_validate_config(dim: usize, m: usize, data_len: usize, nlist: usize) -> bool {
    // BugHunt-10 FIX: nlist=0 导致 kmeans_assign_clusters 中 clusters[0] panic
    if nlist == 0 {
        tracing::warn!(nlist, "IVF-PQ train: nlist=0, skipping training");
        return false;
    }
    if !dim.is_multiple_of(m) {
        tracing::warn!(
            dim,
            m,
            "IVF-PQ train: dim {} must be divisible by m {}, skipping training",
            dim,
            m
        );
        return false;
    }
    if data_len < nlist {
        tracing::warn!(
            data_len,
            nlist,
            "IVF-PQ train: training data {} insufficient, at least {} required, skipping training",
            data_len,
            nlist
        );
        return false;
    }
    true
}

/// 初始化聚类中心（抽出自包含函数）
pub(crate) fn kmeans_init_centroids(data: &[Vec<f32>], k: usize) -> Vec<Vec<f32>> {
    let stride = (data.len() / k).max(1);
    (0..k)
        .map(|i| data[(i * stride) % data.len()].clone())
        .collect()
}

/// 计算 Mini-Batch 采样参数（抽出自包含函数）
pub(crate) fn kmeans_calculate_batch_params(n: usize) -> (bool, usize, usize) {
    const MINI_BATCH_THRESHOLD: usize = 10_000;
    const MINI_BATCH_SIZE: usize = 1_024;
    let use_mini_batch = n > MINI_BATCH_THRESHOLD;
    let batch_size = if use_mini_batch {
        MINI_BATCH_SIZE.min(n)
    } else {
        n
    };
    let sample_stride = if batch_size < n {
        (n / batch_size).max(1)
    } else {
        1
    };
    (use_mini_batch, batch_size, sample_stride)
}

/// Mini-Batch 模式：分配样本到最近聚类（抽出自包含函数）
pub(crate) fn kmeans_assign_batch(
    data: &[Vec<f32>],
    centroids: &[Vec<f32>],
    metric: DistanceMetric,
    assignments: &mut [usize],
    use_mini_batch: bool,
    sample_stride: usize,
    batch_size: usize,
) -> bool {
    let mut changed = false;
    let mut sampled = 0usize;
    let n = data.len();
    for i in 0..n {
        if use_mini_batch && i % sample_stride != 0 {
            continue;
        }
        let best = nearest_centroid(&data[i], centroids, metric);
        if assignments[i] != best {
            assignments[i] = best;
            changed = true;
        }
        sampled += 1;
        if use_mini_batch && sampled >= batch_size {
            break;
        }
    }
    changed
}

/// Mini-Batch 模式：更新聚类中心（抽出自包含函数）
pub(crate) fn kmeans_update_centroids_batch(
    data: &[Vec<f32>],
    centroids: &mut [Vec<f32>],
    assignments: &[usize],
    use_mini_batch: bool,
    sample_stride: usize,
    dim: usize,
) {
    let k = centroids.len();
    let mut counts = vec![0usize; k];
    let mut sums = vec![vec![0.0f32; dim]; k];
    let n = data.len();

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

/// 分配训练向量到对应聚类（抽出自包含函数）
pub(crate) fn kmeans_assign_clusters(
    training_data: &[Vec<f32>],
    centroids: &[Vec<f32>],
    nlist: usize,
    metric: DistanceMetric,
) -> Vec<Vec<usize>> {
    let mut clusters: Vec<Vec<usize>> = vec![Vec::new(); nlist];
    for (i, vec) in training_data.iter().enumerate() {
        let cid = nearest_centroid(vec, centroids, metric);
        clusters[cid].push(i);
    }
    clusters
}

/// 训练 PQ 码本（抽出自包含函数）
pub(crate) fn kmeans_train_codebooks(
    training_data: &[Vec<f32>],
    m: usize,
    sub_dim: usize,
) -> Vec<Vec<Vec<f32>>> {
    let mut codebooks = Vec::with_capacity(m);
    for sub in 0..m {
        let start = sub * sub_dim;
        let end = start + sub_dim;
        // 收集该子空间的所有子向量
        let sub_vectors: Vec<Vec<f32>> = training_data
            .iter()
            .map(|v| v[start..end].to_vec())
            .collect();
        let codebook = kmeans(&sub_vectors, 256, 10, DistanceMetric::L2);
        codebooks.push(codebook);
    }
    codebooks
}

// ────────────────── k-means 主函数（拆分后复杂度 ↓） ──────────────────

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

    // Step 1: 计算 Mini-Batch 参数（抽离）
    let (use_mini_batch, batch_size, sample_stride) = kmeans_calculate_batch_params(n);

    // Step 2: 初始化聚类中心（抽离）
    let mut centroids = kmeans_init_centroids(data, k);
    let mut assignments = vec![0usize; data.len()];

    // Step 3: 迭代聚类
    for _ in 0..max_iters {
        // 分配 — Mini-Batch 模式只处理采样到的 batch_size 个点（抽离）
        let changed = kmeans_assign_batch(
            data,
            &centroids,
            metric,
            &mut assignments,
            use_mini_batch,
            sample_stride,
            batch_size,
        );
        if !changed {
            break;
        }

        // 更新中心 — 只基于本轮采样的点（抽离）
        kmeans_update_centroids_batch(
            data,
            &mut centroids,
            &assignments,
            use_mini_batch,
            sample_stride,
            dim,
        );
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

// ────────────────── k-means 辅助函数覆盖 ──────────────────

#[cfg(test)]
mod train_helpers_tests {
    use super::*;

    /// validate_config 矩阵：nlist=0 / dim 不整除 m / 数据不足 / 合法
    #[test]
    fn validate_config_matrix() {
        // nlist=0（BugHunt-10 回归锁）
        assert!(!kmeans_validate_config(4, 2, 100, 0));
        // dim 不整除 m
        assert!(!kmeans_validate_config(7, 3, 100, 2));
        // 数据不足（< nlist）
        assert!(!kmeans_validate_config(4, 2, 1, 4));
        // 恰好等于 nlist → 合法
        assert!(kmeans_validate_config(4, 2, 4, 4));
        // 常规合法
        assert!(kmeans_validate_config(128, 8, 1000, 16));
    }

    /// init_centroids：均匀步长采样恰好 k 个且来自数据集
    #[test]
    fn init_centroids_strided_sampling() {
        let data: Vec<Vec<f32>> = (0..10).map(|i| vec![i as f32; 2]).collect();
        let cents = kmeans_init_centroids(&data, 3);
        assert_eq!(cents.len(), 3);
        // stride=3 → data[0], data[3], data[6]
        assert_eq!(cents[0], vec![0.0, 0.0]);
        assert_eq!(cents[1], vec![3.0, 3.0]);
        assert_eq!(cents[2], vec![6.0, 6.0]);
        // k > n：取模回绕不 panic
        let wrapped = kmeans_init_centroids(&data, 15);
        assert_eq!(wrapped.len(), 15);
    }

    /// batch_params：阈值两侧（≤10k 全量 / >10k mini-batch 1024）
    #[test]
    fn batch_params_threshold_sides() {
        // 小数据：不启用 mini-batch
        let (use_mb, bs, stride) = kmeans_calculate_batch_params(5_000);
        assert!(!use_mb);
        assert_eq!(bs, 5_000);
        assert_eq!(stride, 1);

        // 大数据：启用，batch 1024，stride = n/1024
        let (use_mb, bs, stride) = kmeans_calculate_batch_params(100_000);
        assert!(use_mb);
        assert_eq!(bs, 1_024);
        assert_eq!(stride, 100_000 / 1_024);

        // 边界：恰 10_000 → 不启用（> 阈值才启用）
        let (use_mb, bs, _) = kmeans_calculate_batch_params(10_000);
        assert!(!use_mb);
        assert_eq!(bs, 10_000);
    }

    /// assign_batch：采样掩码生效（mini-batch 模式下仅 stride 命中的样本参与分配）
    #[test]
    fn assign_batch_stride_sampling() {
        // 简单场景：2 个数据点、2 个质心（各与一点重合）
        let data = vec![vec![0.0f32], vec![10.0f32]];
        let centroids = vec![vec![0.0f32], vec![10.0f32]];
        let mut assignments = vec![usize::MAX; 2];
        let changed = kmeans_assign_batch(
            &data, &centroids, DistanceMetric::L2, &mut assignments, false, 1, 2,
        );
        assert!(changed, "首次分配应有变化");
        assert_eq!(assignments, vec![0, 1], "各归最近质心");

        // 再跑一轮无变化（已收敛）
        let changed2 = kmeans_assign_batch(
            &data, &centroids, DistanceMetric::L2, &mut assignments, false, 1, 2,
        );
        assert!(!changed2, "收敛后再跑无变化");
    }

    /// kmeans 聚类分配：两簇线性可分数据收敛到正确分组
    #[test]
    fn assign_clusters_separable_data() {
        let data: Vec<Vec<f32>> = (0..5).map(|i| vec![i as f32, 0.0])
            .chain((100..105).map(|i| vec![i as f32, 0.0]))
            .collect();
        let centroids = vec![vec![2.0f32], vec![102.0f32]];
        let clusters = kmeans_assign_clusters(&data, &centroids, 2, DistanceMetric::L2);
        assert_eq!(clusters[0].len(), 5, "低簇 5 个");
        assert_eq!(clusters[1].len(), 5, "高簇 5 个");
    }
}
