//! 实现成熟度: [Partial]
//!
//! Vamana 图配置

use crate::storage::vector::DistanceMetric;
use serde::{Deserialize, Serialize};

/// Vamana graph configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaConfig {
    pub max_degree: usize,
    pub beam_width: usize,
    pub alpha: f32,
    pub(crate) metric_code: u8,
    pub dim: usize,
    /// H55: 图优化迭代轮数（None=默认 2 轮，高维数据可增大）
    pub optimize_rounds: Option<usize>,
}

impl Default for VamanaConfig {
    fn default() -> Self {
        VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0,
            dim: 128,
            optimize_rounds: None,
        }
    }
}

impl VamanaConfig {
    pub fn new(
        dim: usize,
        max_degree: usize,
        beam_width: usize,
        alpha: f32,
        metric: DistanceMetric,
    ) -> Self {
        VamanaConfig {
            dim,
            max_degree,
            beam_width,
            alpha,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
                DistanceMetric::InnerProduct => 2,
            },
            optimize_rounds: None,
        }
    }

    pub fn metric(&self) -> DistanceMetric {
        match self.metric_code {
            1 => DistanceMetric::L2,
            2 => DistanceMetric::InnerProduct,
            _ => DistanceMetric::Cosine,
        }
    }
}
