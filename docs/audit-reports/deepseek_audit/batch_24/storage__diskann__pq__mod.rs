//! 实现成熟度: [Partial]
//!
//! Product Quantization (PQ) 模块 — DiskANN 向量压缩
//!
//! PQ 通过将向量分割为子空间，每个子空间量化到 256 个质心，
//! 每个子空间存储一个字节，实现约 32:1 压缩。
//! 模块拆分为：
//! - `config`: PQ 配置和编解码器结构定义
//! - `codec`: 编解码和距离计算实现
//! - `kmeans`: K-Means 聚类算法

mod codec;
mod config;
mod kmeans;

pub use config::{PqCodec, PqConfig};
// BugHunt-18: 暴露 kmeans 供 tests/ 集成测试验证边界行为
#[doc(hidden)]
pub use kmeans::kmeans;
