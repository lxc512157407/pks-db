use super::util::map_wal_op_to_dsqp;
use crate::auth::rbac::{AuthorizationContext, Authorizer};
use crate::error::PksError;
use crate::hooks::{GateAction, HookCtx, PksHook};
use crate::storage::wal::WalEntry;
use std::sync::Arc;

// ── 权限前置钩子（before_gate，可短路）──────────────────────────────

/// 权限前置钩子：检查 Principal 对 (op, table) 是否有写权限。
///
/// - Principal = None（未认证）→ ShortCircuit(PermissionDenied)（网络部署 fail-closed）
/// - 权限不足 → ShortCircuit(PermissionDenied)
/// - 通过 → Continue
///
/// **谁会因 Principal=None 被拒**（注释与行为对齐，扫描 #5 修正）：
/// - 嵌入式（无 auth）：不注入本钩子，自然放行。
/// - SM9 用户会话：sm9_auth_middleware scope 注入 Principal，正常过闸门。
/// - **API Key 直连（非 SM9）**：check_auth 只验 Key 不构造 Principal，task-local
///   为 None → 本钩子 fail-closed 拒绝一切写。**这是当前真实行为**——API Key
///   单 Key 模型无法区分用户身份，写操作须走 SM9 或集群内部转发
///   （via_principal 还原，见 http_dsqp::extract_via_principal）。
///   嵌入式宿主如需 API Key 写权限，须自行 principal_context::scope 注入身份。
pub struct AuthzHook {
    authorizer: Arc<dyn Authorizer>,
}

impl AuthzHook {
    pub fn new(authorizer: Arc<dyn Authorizer>) -> Self {
        Self { authorizer }
    }
}

impl PksHook for AuthzHook {
    fn name(&self) -> &'static str {
        "authz"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                // CR-2026-09-08-P14：内部表（`__` 前缀：用户目录/审计/CDC 等系统表）
                // 的 ensure/写是**节点内部写**（build 期 ensure_user_tables、审计
                // writer、registry 回灌），无外部请求上下文属正常——按"表级系统
                // 写"放行，不适用外部请求的 fail-closed。用户表维持 fail-closed
                //（无认证的 DML 一律拒，语义不变）。此前系统表 ensure 也被拦，
                // 分布式 build 直接失败（真 E2E 首跑暴露；单节点路径不经
                // leader_dml 闸门故未察觉）。
                if ctx.table.starts_with("__") {
                    return GateAction::Continue;
                }
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    "leader_dml 权限钩子：未认证请求被拒绝（fail-closed）".into(),
                )));
            }
        };
        let Some(op) = map_wal_op_to_dsqp(&ctx.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "leader_dml 权限钩子：未知操作类型 {:?}",
                ctx.op_type
            ))));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: ctx.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "权限拒绝：{} 无权对 {} 执行 {:?}",
                principal.id, ctx.table, ctx.op_type
            )))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }

    /// 批量表级：所有 entry 共享 (principal, table) 维度，**只调一次 authorize**。
    /// 真正的零成本：8192 行批量只跑 1 次 RBAC 查表，不是 8192 次。
    ///
    /// principal 来源：与 `HookCtx::request` 一致，从 task-local `current_auth()` 取
    /// （批量路径无 `HookCtx` 透传 principal；统一从同一源取保证不变量一致）。
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        // 表级同构校验：批量路径上所有 entry 必属同一 table（insert_many_with_txn 一次性进同一张表）
        let first = &entries[0];
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "批量闸门拒绝：异构批量 ({:?}/{}) 与 ({:?}/{})，请上层拆批",
                    first.op_type, first.table, e.op_type, e.table
                ))));
            }
        }
        // principal 走 task-local（与 HookCtx::request 同源）
        // 内部表豁免同单条版（CR-2026-09-08-P14，见 before_gate 注释）
        if first.table.starts_with("__") {
            return GateAction::Continue;
        }
        let Some(principal) = crate::auth::principal_context::current() else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                "leader_dml 权限钩子：批量未认证请求被拒绝（fail-closed）".into(),
            )));
        };
        let Some(op) = map_wal_op_to_dsqp(&first.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "leader_dml 权限钩子：批量未知操作类型 {:?}",
                first.op_type
            ))));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: first.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(&principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "权限拒绝：{} 无权对 {} 执行批量 {:?}（{} 行）",
                principal.id,
                first.table,
                first.op_type,
                entries.len()
            )))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }
}
