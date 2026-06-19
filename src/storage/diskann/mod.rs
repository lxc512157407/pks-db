//! DiskANN — 磁盘向量索引，支持十亿级 ANN 检索
//!
//! 设计：
//!   1. Vamana 图（DiskANN 核心）：单层有向图，适配磁盘访问模式
//!   2. PQ 压缩（乘积量化）：32:1 压缩比，PQ 编码在内存，原始向量在磁盘
//!   3. 自适应索引选择：<10K 暴力搜索，10K-1M HNSW，>1M DiskANN
//!   4. 非对称距离估算：查询不做压缩，通过 PQ 编码查表计算距离

pub mod helpers;
pub mod index;
mod index_helpers;
pub mod pq;
pub mod vamana;
// Re-export all public types for backward compatibility
pub use index::{select_index_type, DiskAnnIndex, VectorIndexType};
pub use pq::{PqCodec, PqConfig};
pub use vamana::{VamanaConfig, VamanaGraph};
