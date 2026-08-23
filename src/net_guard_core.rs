//! SSRF 防护核心 IP 校验（Plan34 S1：已下沉 `pks_obs::net_guard_core`）。
//!
//! 此处模块级 re-export 保持 `crate::net_guard_core::` 引用零改动
//! （net_guard.rs 内部引用同 crate 内模块）。
pub use pks_obs::net_guard_core::*;
