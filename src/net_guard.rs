//! SSRF 防护（Plan34 S1：已下沉 `pks_obs::net_guard`）。
//!
//! 此处 re-export 保持全库 `crate::net_guard::` 引用零改动。
pub use pks_obs::net_guard::*;
