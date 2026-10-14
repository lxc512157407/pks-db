//! 实现成熟度: [Partial]
//!
//! Product Quantization (PQ) 模块 — DiskANN 向量压缩
//!
//! PQ 通过将向量分割为子空间，每个子空间量化到质心（默认 256=u8 码，
//! 56-🟢-6 后码存储统一 u16，SIFT1M_DISKANN_CENT 可配至 65536=真 16bit 码，
//! 压缩比 32:1 / 16:1 两档）。
//! 模块拆分为：
//! - `config`: PQ 配置和编解码器结构定义
//! - `codec`: 编解码和距离计算实现
//! - `kmeans`: K-Means 聚类算法
//! - `opq`: OPQ 旋转（56-🟢-6 架构战役，PCA 预旋转近似）

mod codec;
mod config;
mod kmeans;
mod opq;

pub use config::{PqCodec, PqConfig};
// BugHunt-18: 暴露 kmeans 供 tests/ 集成测试验证边界行为
#[doc(hidden)]
pub use kmeans::kmeans;
// 56-🟢-6 架构战役：OPQ 旋转工具（learn_rotation/apply_rotation）
pub use opq::{apply_rotation, learn_rotation};
