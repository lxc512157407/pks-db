//! ALT-Index — 自适应学习型混合索引
//!
//! 基于 ICDE'25 "ALT-Index: A Hybrid Learned Index with Adaptive
//! Radix Tree" (Yuxin Yang et al., 华中科技大学)
//!
//! 核心架构：
//!   上层：学习型索引（分段线性模型，GPL 分割算法）
//!   下层：ART（自适应基数树，处理学习误差区域）
//!   指针缓冲区：消除冗余遍历
//!
//! 实现成熟度: [Partial]

pub mod art;
pub mod gpl;
pub mod index;
pub mod manager;

// 重新导出公共 API，保持对外接口不变
pub use gpl::{LinearSegment, gpl_segment};
pub use index::{AltIndex, AltIndexConfig, AltIndexStats};
pub use manager::AltIndexManager;
#[cfg(test)]
mod gpl_tests;
#[cfg(test)]
mod art_tests;
#[cfg(test)]
mod ops_more_tests;
#[cfg(test)]
mod manager_tests;
