//! TurboQuant 数据无关向量量化 + HPC-ColPali 压缩 + GustANN 调度
//!
//! - TurboQuant (ICLR 2026, Google): 数据无关 3-bit 向量量化
//! - HPC-ColPali (KDD 2025 Workshop): 多向量文档 K-Means 压缩
//! - GustANN (SIGMOD 2025, 清华): GPU+SSD 协同搜索调度

mod quantizer;
mod compressor;
mod scheduler;

pub use quantizer::TurboQuantizer;
pub use scheduler::GustAnnScheduler;
pub(crate) use compressor::MultiVectorCompressor;
