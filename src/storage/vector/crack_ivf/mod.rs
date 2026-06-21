//! CrackIVF: 自适应分区索引（Cracking Vector Index — VLDB 2025）
//!
//! 实现成熟度: [Partial]
//!
//! 核心思想：传统 IVF 需要预先训练聚类中心，冷启动时无法搜索。
//! CrackIVF 将"数据库 cracking"思想引入向量索引：
//! 1. 初始状态：不训练，直接暴力搜索（零索引延迟）
//! 2. 每次搜索后，根据查询位置"裂开"（crack）空间，形成自适应分区
//! 3. 随着查询量增加，分区越来越精细，搜索越来越快
//! 4. 最终收敛到接近预训练 IVF 的性能
//!
//! 效果：
//! - 零索引初始化时间（vs IVF 的 k-means 训练时间）
//! - 10-1000x 加速冷启动查询
//! - 最终查询性能接近预训练 IVF
//!
//! 适用场景：
//! - 冷启动 / 即时查询（数据刚加载就需搜索）
//! - 查询分布不均匀（热点区域自动优化）
//! - 与 LAI 自适应索引理念完美契合

pub mod core;
pub mod partitioning;
pub mod search;

pub use core::{CrackIvfConfig, CrackIvfIndex};
