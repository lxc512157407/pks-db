//! 公共 k-means 接口
//!
//! 实现成熟度: [Full]
//!
//! 提供供外部模块（如 HNSW PQ 压缩）复用的 k-means 聚类接口。

use super::super::distance::DistanceMetric;
use super::train;

/// 公共接口：L2 距离 k-means（供 HNSW PQ 压缩复用）
pub fn kmeans_public(data: &[Vec<f32>], k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    train::kmeans(data, k, max_iters, DistanceMetric::L2)
}
