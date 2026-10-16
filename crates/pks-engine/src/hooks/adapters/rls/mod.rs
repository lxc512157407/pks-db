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
// SQL 声明策略（CREATE/DROP POLICY）的注册表适配门（plan63，2026-10-15）
mod sql_policy_gate;

pub use ownership_hook::*;
pub use policy_types::*;
pub use resolver::*;
pub use rls_hook::*;
pub use sql_policy_gate::*;

// 顺手修复（codeview 2026-09-27）：`#[cfg(test)] mod tests;` 悬空引用——
// tests.rs 不存在（拆分收官 5f66e2bb 遗留），distributed feature 的 test
// 构建 E0583 断链。实际测试在 coverage_tests.rs，删除悬空声明。
#[cfg(test)]
mod coverage_tests;
