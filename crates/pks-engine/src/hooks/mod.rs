//! 统一钩子体系 —— Plan34 S1：契约层已抽 `pks-hooks` crate，本模块保留
//! 根包侧装配（具体插件实现 + 注册入口）。
//!
//! - `pks_hooks`（crates/pks-hooks）：`PksHook` trait + `HookRegistry` +
//!   `HookCtx`/`AccessCtx`/`GateAction`/`AccessResult`——仅依赖 pks-common；
//! - 本模块 `adapters.rs`：全部具体插件（AccessLogHook/AuthzHook/FreshnessHook/
//!   HotRegionHook/AuditValueHook/AuditLeaderHook/AuditNodeHook/RaftFlowHook 等），
//!   依赖 distributed/engine/auth 内部件，未来随 pks-engine 收编。
//!
//! 此处 re-export 保持全库 `crate::hooks::{PksHook, HookRegistry, ...}` 引用零改动。

/// 具体钩子插件实现（依赖 distributed feature 面）。
#[cfg(feature = "distributed")]
pub mod adapters;

/// 写操作日志插件设施（WriteLogger trait + LogContext + AuditLogManagerLogger
/// + 操作敏感度分级）。Plan34 S4-1 自 auth/leader_dml_hooks.rs 随迁——审计
/// logger 是 hooks adapter 的支撑设施（依赖 audit_log，进不了 pks-auth）。
pub mod write_logger;

pub use pks_hooks::{
    AccessCtx, AccessResult, GateAction, HookCtx, HookRegistry, PksHook, QueryAction, QueryCtx,
};
// AckLevel 经 pks_common::types 与根包 distributed re-export 双路可达；
// hooks 命名空间的 AckLevel（原 fallback）已随 Plan34 破环#10 删除，
// pks_hooks::AckLevel 即 pks_common::types::AckLevel 的 re-export。
pub use pks_common::types::AckLevel;
