//! 统一 `PksHook` 适配器：把横切能力（权限/新鲜度/审计/复制/热区/访问记录）
//! 直接实现为 `PksHook`，挂到 `HookRegistry` 的挂载点。
//!
//! 旧钩子体系（`HookManager` + `LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/
//! `ApplyBeforeHook`/`ApplyAfterHook` 四 trait + `DmlContext`/`ApplyContext`/
//! `BeforeAction`）已删除。本模块直接持有底层依赖（`Authorizer`/`WriteLogger`），
//! 在挂载点方法里内联等价逻辑，不再委托旧 impl。
//!
//! 保留 `WriteLogger`/`LogContext`（审计 logger 插件 trait，被审计适配器持有）。
//! `WalReplicationHook`（Raft 复制核心）仍在 `distributed/wal_hook.rs`，被 `RaftFlowHook` 包装。
//!
//! 2026-09-05 plan46：原单文件 adapters.rs（2497 行）按插件域拆为子模块目录。
//! 拆分为零语义搬运：对外路径 `hooks::adapters::*` 经 re-export 零漂移；原单
//! 文件顶层命名空间（`Arc`/`HookCtx`/`GateAction` 等）镜像保留——tests 的
//! `use super::*` 与子模块的 `super::AccessCtx` 路径依赖它们。

mod access_log;
mod alert_webhook;
mod audit;
mod authz;
mod cdc;
mod freshness;
mod hot_region;
#[cfg(feature = "auth-oauth")]
mod jwt;
mod query_hooks;
mod raft_flow;
mod rls;
mod util;

// ── 对外 API（re-export 保持 `hooks::adapters::*` 路径零漂移）──────────

pub use access_log::AccessLogHook;
pub use alert_webhook::{AlertWebhookConfig, AlertWebhookHook};
pub use audit::{AuditLeaderHook, AuditNodeHook, AuditValueHook};
pub use authz::AuthzHook;
pub use cdc::CdcHook;
pub use freshness::{FreshnessHook, IntentDefenseHook};
pub use hot_region::HotRegionHook;
#[cfg(feature = "auth-oauth")]
pub use jwt::JwtAuthHook;
pub use query_hooks::{ColumnSecurityHook, MaskingHook, QueryAuditHook};
pub use raft_flow::RaftFlowHook;
pub use rls::{
    CompiledPolicyCache, NoopRowOwnerResolver, OwnerEqualsPredicate, OwnershipGateHook,
    RlsDecision, RlsHook, RlsPolicy, RowOwnerLookup, RowOwnerResolver, RowPredicate,
    SqlPoliciesPredicate, SqlRlsGate, StorageRowOwnerResolver,
};

// tests 白盒访问的私有 helpers（原单文件同模块私有可见，目录化后经此保持可达）。
// lib 构建（非 test）下无使用方，仅为 #[cfg(test)] tests 模块保留可达性。
#[allow(unused_imports)]
#[cfg(test)]
pub(crate) use audit::on_behalf_of_extend;
#[allow(unused_imports)]
#[cfg(test)]
pub(crate) use util::freshness_now_secs;

// 原单文件顶层命名空间镜像：tests `use super::*` 与子模块 `super::AccessCtx` 依赖。
// hooks 行被子模块经 `super::` 常驻使用；AckLevel 仅 tests 使用，cfg(test) 门控
// （check --lib 不编译 tests，裸 import 会成 unused 告警）。
#[cfg(test)]
use crate::distributed::types::AckLevel;
use crate::hooks::{AccessCtx, AccessResult, QueryAction, QueryCtx};
#[cfg(test)]
pub(crate) mod tests;
