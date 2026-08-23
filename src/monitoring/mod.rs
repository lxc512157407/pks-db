//! 运行时监控体系（Plan34 S1：已下沉 `pks_obs::monitoring`）。
//!
//! 此处模块级 re-export 保持全库 `crate::monitoring::` 引用零改动。
pub use pks_obs::monitoring::*;
