use crate::error::PksError;
use crate::hooks::{GateAction, HookCtx, PksHook};
use crate::storage::wal::WalEntry;
use std::sync::Arc;

// ── 行级安全钩子（before_gate，可短路；批量重写为行级聚合）──────────

// ===== 模块拆分（2026-09-26，自原 1181 行单文件按层拆出）=====
// RlsHook（读写路径行级安全主钩子）
mod rls_hook;
// StorageRowOwnerResolver（存储侧归属解析）
mod resolver;
// OwnershipGateHook（DML 归属闸门钩子）
mod ownership_hook;
// 策略类型族：RlsPolicy/RlsDecision/RowOwnerLookup/Noop/OwnerEquals/CompiledPolicyCache
mod policy_types;

pub use ownership_hook::*;
pub use policy_types::*;
pub use resolver::*;
pub use rls_hook::*;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod coverage_tests;
