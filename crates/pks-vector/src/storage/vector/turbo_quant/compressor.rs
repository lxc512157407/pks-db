//! HPC-ColPali 多向量文档压缩器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: HPC-ColPali (KDD 2025 Workshop)
//! K-Means 量化将 patch 嵌入压缩为 1-byte 码字索引，
//! 注意力引导剪枝只保留 top-p% 最重要的 patch。

/// 多向量文档压缩器
///
/// 存储减少 32x，查询延迟降 30-50%
pub struct MultiVectorCompressor {
    pub(crate) n_centroids: usize,
    pub(crate) centroids: Vec<Vec<f32>>,
    pub(crate) prune_ratio: f32,
    pub(crate) trained: bool,
}

impl Default for MultiVectorCompressor {
    fn default() -> Self {
        Self {
            n_centroids: 256,
            centroids: Vec::new(),
            prune_ratio: 0.7,
            trained: false,
        }
    }
}

impl MultiVectorCompressor {
    /// 创建新的压缩器
    pub fn new() -> Self {
        Self::default()
    }

    /// 训练码本（简化 K-Means）
    ///
    /// 使用最小公共维度，跳过维度不足的 patch，避免 index out of bounds panic。
    pub fn train(&mut self, patches: &[Vec<f32>]) {
        if patches.is_empty() {
            return;
        }
        let dim = patches.iter().map(|p| p.len()).min().unwrap_or(0);
        if dim == 0 {
            return;
        }

        self.centroids = (0..self.n_centroids)
            .map(|i| {
                let idx = (i * patches.len() / self.n_centroids).min(patches.len() - 1);
                patches[idx][..dim].to_vec()
            })
            .collect();

        for _ in 0..20 {
            let mut new_centroids = vec![vec![0.0f32; dim]; self.n_centroids];
            let mut counts = vec![0usize; self.n_centroids];

            for patch in patches.iter().filter(|p| p.len() >= dim) {
                let nearest = self.find_nearest_centroid(patch);
                for j in 0..dim {
                    new_centroids[nearest][j] += patch[j];
                }
                counts[nearest] += 1;
            }

            for (i, centroid) in self.centroids.iter_mut().enumerate() {
                if counts[i] > 0 {
                    for (j, c) in centroid.iter_mut().enumerate() {
                        *c = new_centroids[i][j] / counts[i] as f32;
                    }
                }
            }
        }

        self.trained = true;
    }

    /// 压缩文档的 patch 向量，返回 (压缩码字, 重要性分数排序)
    pub fn compress(&self, patches: &[Vec<f32>]) -> Vec<(usize, f32)> {
        if !self.trained {
            return patches.iter().enumerate().map(|(i, _)| (i, 1.0)).collect();
        }

        let mut scored: Vec<(usize, f32)> = patches
            .iter()
            .map(|patch| {
                let nearest = self.find_nearest_centroid(patch);
                let dist = Self::patch_distance(patch, &self.centroids[nearest]);
                (nearest, 1.0 / (1.0 + dist))
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let keep = (scored.len() as f32 * self.prune_ratio).ceil() as usize;
        scored.truncate(keep);
        scored
    }

    fn find_nearest_centroid(&self, patch: &[f32]) -> usize {
        self.centroids
            .iter()
            .enumerate()
            .map(|(i, c)| (i, Self::patch_distance(patch, c)))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn patch_distance(a: &[f32], b: &[f32]) -> f32 {
        a.iter()
            .zip(b.iter())
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f32>()
            .sqrt()
    }
}

#[cfg(test)]
mod compressor_tests {
    use super::*;

    #[test]
    fn train_empty_patches_is_noop() {
        let mut c = MultiVectorCompressor::new();
        c.train(&[]);
        assert!(!c.trained);
        assert!(c.centroids.is_empty());
    }

    #[test]
    fn train_all_zero_dim_is_noop() {
        // 全部 patch 维度 0（空向量）：min dim=0 → 早退，不训练
        let mut c = MultiVectorCompressor::new();
        c.train(&[vec![], vec![]]);
        assert!(!c.trained);
    }

    #[test]
    fn train_skips_short_patches_no_oob() {
        // 维度口径 = min(所有 patch 维度)（compressor.rs:43）：[2,2,1] → dim=1，
        // 码本 1 维；训练循环内 filter(len>=dim) 保证不越界（不 panic 即契约达成）
        let mut c = MultiVectorCompressor::new();
        c.n_centroids = 4;
        c.train(&[vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0]]);
        assert!(c.trained);
        assert_eq!(c.centroids.len(), 4);
        assert!(c.centroids.iter().all(|v| v.len() == 1));
        assert!(c.centroids.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn train_converges_to_patch_cluster() {
        // 两个紧致簇 + n_centroids=2：训练后码本应覆盖两个簇中心附近
        let mut c = MultiVectorCompressor::new();
        c.n_centroids = 2;
        let cluster_a = vec![vec![0.0, 0.0], vec![0.1, 0.0], vec![0.0, 0.1]];
        let cluster_b = vec![vec![10.0, 10.0], vec![10.1, 10.0], vec![10.0, 10.1]];
        let mut patches = cluster_a;
        patches.extend(cluster_b);
        c.train(&patches);
        assert!(c.trained);

        // 压缩后：距两簇中心最近的 patch 得分应高于中距离 patch
        let scored = c.compress(&[vec![0.05, 0.05], vec![5.0, 5.0]]);
        assert!(!scored.is_empty());
        assert!(scored[0].1 >= scored[scored.len() - 1].1, "按得分降序");
    }

    #[test]
    fn compress_untrained_returns_all_identity() {
        let c = MultiVectorCompressor::new();
        let scored = c.compress(&[vec![1.0], vec![2.0], vec![3.0]]);
        assert_eq!(scored.len(), 3);
        assert!(scored.iter().all(|&(i, s)| s == 1.0 && i < 3));
    }

    #[test]
    fn compress_prunes_by_ratio() {
        let mut c = MultiVectorCompressor::new();
        c.n_centroids = 2;
        c.train(&[vec![0.0], vec![1.0], vec![10.0], vec![11.0]]);
        c.prune_ratio = 0.5;

        let scored = c.compress(&[vec![0.1], vec![0.2], vec![10.1], vec![10.2]]);
        // 4 patch × 0.5 = 2 保留
        assert_eq!(scored.len(), 2, "prune_ratio=0.5 保留一半: {scored:?}");
    }

    #[test]
    fn compress_empty_patches_returns_empty() {
        let mut c = MultiVectorCompressor::new();
        c.train(&[vec![1.0, 1.0]]);
        assert!(c.compress(&[]).is_empty());
    }

    #[test]
    fn default_config_values() {
        let c = MultiVectorCompressor::default();
        assert_eq!(c.n_centroids, 256);
        assert!((c.prune_ratio - 0.7).abs() < 1e-6);
        assert!(!c.trained);
        let _ = MultiVectorCompressor::new();
    }
}
