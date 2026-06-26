//! PDX: Partition Dimensions Across — 向量列式存储布局
//!
//! 实现成熟度: [Partial]
//!
//! 论文: PDX (SIGMOD 2025, CWI Amsterdam)
//! 将向量按维度垂直存储，实现维度剪枝距离计算和缓存友好内存访问。
//! 比 SIMD 优化水平布局平均快 40%，PDX-BOND 精确搜索比 FAISS 快 2.5-4.0x。

pub mod layout;
#[allow(unused_imports)]
mod pruning;

pub use layout::{PdxStats, PdxStore};
