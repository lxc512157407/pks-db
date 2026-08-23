//! 向量流处理引擎辅助类型（从 vector_stream.rs 拆分）
//!
//! 配置和统计类型独立存放，减少主文件体积。

use super::distance::DistanceMetric;

/// 向量流处理引擎配置
#[derive(Debug, Clone)]
pub struct VectorStreamConfig {
    /// 距离度量
    pub metric: DistanceMetric,
    /// 维度
    pub dim: usize,
    /// 默认过滤阈值
    pub default_threshold: f32,
    /// 默认 Top-K 大小
    pub default_k: usize,
}

impl Default for VectorStreamConfig {
    fn default() -> Self {
        Self {
            metric: DistanceMetric::Cosine,
            dim: 128,
            default_threshold: 0.1,
            default_k: 10,
        }
    }
}

/// 流引擎统计
#[derive(Debug, Clone)]
pub struct StreamStats {
    pub operator_count: usize,
    pub processed_count: u64,
}
