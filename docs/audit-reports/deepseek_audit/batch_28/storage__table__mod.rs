//! 表级组合根。
//!
//! `TableHandle` 把存储引擎、索引插件和统计收集器组合在一起，替代继续扩张的 TableState。

pub mod handle;
pub mod stats;

pub use handle::TableHandle;
pub use stats::{NoopStatsCollector, StatsCollector, TableStats};
