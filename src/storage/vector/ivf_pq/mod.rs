//! IVF-PQ 向量索引引擎
//!
//! IVF (Inverted File Index)：将向量空间分成 nlist 个聚类（Voronoi cells），
//! 搜索时只扫描最近 nprobe 个聚类，大幅减少距离计算量。
//!
//! PQ (Product Quantization)：将高维向量切分成 m 个子空间，
//! 每个子空间用 kmeans 聚类中心编码，将内存占用大幅降低。
//!
//! 适用场景：
//! - 大规模数据集（>10 万条）：构建速度比 HNSW 快 5-10x
//! - 内存受限：PQ 压缩比可达 32:1
//! - 搜索精度可接受略低（PQ 是有损压缩）

mod core;
mod train;
mod search;
mod public;

pub use core::{IvfPqConfig, IvfPqIndex};
pub use public::kmeans_public;
pub(crate) use train::{kmeans, nearest_centroid};
