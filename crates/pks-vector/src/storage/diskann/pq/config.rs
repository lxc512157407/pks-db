//! 实现成熟度: [Partial]
//!
//! PQ 配置和编解码器结构定义

use crate::vector::DistanceMetric;
use serde::{Deserialize, Serialize};

/// PQ configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqConfig {
    pub num_subspaces: usize,
    pub centroids_per_subspace: usize,
    pub dim: usize,
    /// kmeans 训练迭代数（BATCH-56 56-🟢-5）：此前 train 内写死 10 轮，高维码本
    /// 质量受限；现可配，默认 25 对齐 ivf_pq 侧口径（IvfPqConfig::kmeans_iters）。
    #[serde(default = "default_kmeans_iters")]
    pub kmeans_iters: usize,
    pub(crate) metric_code: u8,
}

fn default_kmeans_iters() -> usize {
    25
}

impl PqConfig {
    pub fn new(dim: usize, num_subspaces: usize, metric: DistanceMetric) -> Self {
        PqConfig {
            num_subspaces: num_subspaces.min(dim),
            // 56-🟢-6 架构战役 16bit 码字：段内质心数可配（默认 256=u8 码，
            // env SIFT1M_DISKANN_CENT 提至 65536=u16 码需配合 u16 码存储——
            // VamanaNode.pq_code 与 distance 签名已 u16 化，两档共存）。
            centroids_per_subspace: std::env::var("SIFT1M_DISKANN_CENT")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|&c| (1..=65536).contains(&c))
                .unwrap_or(256),
            kmeans_iters: default_kmeans_iters(),
            dim,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
                DistanceMetric::InnerProduct => 2,
            },
        }
    }

    pub fn sub_dim(&self) -> usize {
        if self.num_subspaces == 0 {
            return 0;
        }
        self.dim / self.num_subspaces
    }

    pub fn code_size(&self) -> usize {
        self.num_subspaces
    }

    pub fn compression_ratio(&self) -> f64 {
        if self.num_subspaces == 0 {
            return 0.0;
        }
        (self.dim * 4) as f64 / self.num_subspaces as f64
    }
}

/// PQ codebook + encoder
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqCodec {
    pub config: PqConfig,
    pub(crate) codebooks: Vec<Vec<Vec<f32>>>,
    pub(crate) trained: bool,
    /// OPQ 旋转矩阵（56-🟢-6 架构战役）：dim×dim，None=恒等（不旋转，历史
    /// 快照兼容）。启用时 encode/distance_table 输入先经 y=R·x 变换到旋转
    /// 空间，码本也在旋转空间训练——距离语义 L2 保距（正交变换）。
    #[serde(default)]
    pub(crate) rotation: Option<Vec<Vec<f32>>>,
}

impl PqCodec {
    pub fn new(config: PqConfig) -> Self {
        let num_sub = config.num_subspaces;
        let num_cent = config.centroids_per_subspace;
        let sub_dim = config.sub_dim();
        let empty_codebook = || (0..num_cent).map(|_| vec![0.0f32; sub_dim]).collect();
        PqCodec {
            config,
            codebooks: (0..num_sub).map(|_| empty_codebook()).collect(),
            trained: false,
            rotation: None,
        }
    }

    pub fn is_trained(&self) -> bool {
        self.trained
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod pq_config_tests {
    use super::*;
    use crate::storage::vector::distance::DistanceMetric;

    /// new：metric_code 映射 + 均分 dim
    #[test]
    fn new_maps_metric_and_splits_dim() {
        let c = PqConfig::new(128, 8, DistanceMetric::L2);
        assert_eq!(c.dim, 128);
        assert_eq!(c.num_subspaces, 8);
        assert_eq!(c.sub_dim(), 16);
        assert_eq!(c.code_size(), 8, "每子空间 1 字节（256 中心）");
    }

    /// compression_ratio：dim/code_size
    #[test]
    fn compression_ratio_dim_over_code_size() {
        let c = PqConfig::new(128, 8, DistanceMetric::L2);
        // 语义：原始 fp32 字节（dim*4）÷ 压缩后字节 = 128*4/8 = 64x
        assert!((c.compression_ratio() - 64.0).abs() < 1e-9, "128*4/8=64x");
    }

    /// Cosine 与 L2 的 metric_code 不同（判定面锁定）
    #[test]
    fn metric_codes_differ() {
        let l2 = PqConfig::new(64, 4, DistanceMetric::L2);
        let cos = PqConfig::new(64, 4, DistanceMetric::Cosine);
        assert_ne!(l2.metric_code, cos.metric_code);
    }

    /// sub_dim：dim 不能整除时向下取整语义锁
    #[test]
    fn sub_dim_floor_semantics() {
        let c = PqConfig::new(10, 4, DistanceMetric::L2);
        assert_eq!(c.sub_dim(), 2, "10/4 向下取整 2");
    }

    /// code_size：num_subspaces 即字节数
    #[test]
    fn code_size_equals_subspaces() {
        let c = PqConfig::new(64, 16, DistanceMetric::L2);
        assert_eq!(c.code_size(), 16);
    }
}
