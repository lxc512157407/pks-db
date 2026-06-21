//! HybridSearchOptimizer — 混合搜索查询优化器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: MicroNN (SIGMOD 2025, Apple)
//! 根据元数据过滤的选择性自动选择最优执行策略：
//! - 高选择性 → pre-filter：先过滤再搜索
//! - 低选择性 → post-filter：先搜索再过滤
//! - 中间地带 → FAVOR（搜索中实时剪枝）

pub mod optimizer;
pub mod partition;
pub mod scan;

pub use optimizer::{HybridOptimizerStats, HybridSearchOptimizer, HybridStrategy};
