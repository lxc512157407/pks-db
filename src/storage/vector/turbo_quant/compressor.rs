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
