﻿/// HNSW 向量索引模块
///
/// 纯 Rust 自研 HNSW (Hierarchical Navigable Small World) 实现，
/// 用于 AI Agent 的语义搜索和相似度检索。
///
/// 参考论文：
/// - Malkov & Yashunin, "Efficient and robust approximate nearest neighbor
///   search using Hierarchical Navigable Small World graphs", TPAMI 2018
///
/// 子模块：
/// - distance: 向量距离计算（SIMD 优化的 Cosine / L2）
/// - hnsw: HNSW 索引核心（多层图结构、beam search、heuristic neighbor selection）
/// - hnsw_ops: HNSW 内部操作方法（贪心搜索、层搜索、邻居链接等）
/// - store: 向量存储管理器（高层封装，支持元数据和 GPU 暴力搜索）

mod distance;
mod hnsw;
mod hnsw_ops;
mod store;

#[cfg(test)]
mod tests;

// 重导出公共类型，保持外部接口不变
pub use distance::{distance, normalize, DistanceMetric};
pub use hnsw::{HnswConfig, HnswIndex, VectorId};
pub use store::{SearchResult, VectorStore};
