//! 实现成熟度: [Partial]
//!
//! PQ 配置和编解码器结构定义

use crate::storage::vector::DistanceMetric;
use serde::{Deserialize, Serialize};

/// PQ configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqConfig {
    pub num_subspaces: usize,
    pub centroids_per_subspace: usize,
    pub dim: usize,
    pub(crate) metric_code: u8,
}

impl PqConfig {
    pub fn new(dim: usize, num_subspaces: usize, metric: DistanceMetric) -> Self {
        PqConfig {
            num_subspaces: num_subspaces.min(dim),
            centroids_per_subspace: 256,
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
        }
    }

    pub fn is_trained(&self) -> bool {
        self.trained
    }
}
