//! 实例级查询指标（Plan34 S1：已下沉 `pks_obs::metrics`）。
//!
//! 此处 re-export 保持全库 `crate::metrics::` 引用零改动。
pub use pks_obs::metrics::{MetricsSnapshot, PksMetrics, ShardReplicationLag};
