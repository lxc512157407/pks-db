use super::util::{capture_old_new, wal_op_to_audit_str};
use crate::auth::leader_dml_hooks::{LogContext, WriteLogger};
use crate::error::PksResult;
use crate::hooks::{HookCtx, PksHook};
use std::collections::HashMap;
use std::sync::Arc;

// ── 请求层审计后置钩子（after_gate）──────────────────────────────────

/// 请求层审计钩子：在 `after_gate`（闸门已通过、WAL 前）记 DML 操作尝试。
///
/// 映射到 `after_gate`：闸门已通过、WAL 前的"放行了什么"观测点。
/// 当前 `after_gate` 不传最终结果，按"操作已尝试"保守记 success——
/// 真正的最终结果审计在 `after_node`（[`AuditNodeHook`]），那时有 apply 结果。
pub struct AuditLeaderHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditLeaderHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl PksHook for AuditLeaderHook {
    fn name(&self) -> &'static str {
        "audit_leader"
    }
    fn after_gate(&self, ctx: &HookCtx) {
        // 仅 Insert/Update/Delete 走请求层审计（DDL/Follower 回放由状态机层覆盖）
        let op_str = match ctx.op_type {
            crate::storage::wal::WalOpType::Insert => "insert",
            crate::storage::wal::WalOpType::Update => "update",
            crate::storage::wal::WalOpType::Delete => "delete",
            _ => return,
        };
        let log_ctx = LogContext {
            agent_id: ctx
                .principal
                .as_ref()
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "system".into()),
            operation: op_str.into(),
            table: ctx.table.clone(),
            filters: HashMap::new(),
            // after_gate 不传最终结果，保守记 success；最终结果审计在 after_node。
            result: "success".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            // P2 提前落地（身份组追责链）：agent 操作时记"代表哪个用户身份"
            // （on_behalf_of）——行的归属列是创建者（出身），身份组内互通写
            // 不改归属，事后追责靠审计里的 actor（agent_id）+ 本值（所属用户）。
            extend: on_behalf_of_extend(ctx.principal.as_ref()),
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
}

/// 审计 extend 槽的 on_behalf_of 值：principal 是**有身份组映射的 agent** 时
/// 返回 `{"on_behalf_of": "<user_id>"}`，否则 None（普通用户/系统操作无代写语义）。
///
/// 信任根是服务端 `__pks_identity_links` 注册表（超管管理），非客户端声明。
pub(crate) fn on_behalf_of_extend(
    p: Option<&std::sync::Arc<crate::auth::Principal>>,
) -> Option<serde_json::Value> {
    let p = p?;
    let user = crate::auth::identity_group::global_registry().linked_user(&p.id)?;
    if user == p.id {
        return None;
    }
    Some(serde_json::json!({ "on_behalf_of": user }))
}

// ── 状态机层审计后置钩子（after_node）────────────────────────────────

/// 状态机层审计钩子（apply 后）：记录写操作的最终结果。
///
/// 注意去重：同一 lsn 在 Leader 和每个 Follower 各 apply 一次，状态机层
/// 审计钩子需按 lsn 去重（Leader 记一次即可，或幂等写入审计表）。
pub struct AuditNodeHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditNodeHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl PksHook for AuditNodeHook {
    fn name(&self) -> &'static str {
        "audit_node"
    }
    fn after_node(&self, ctx: &HookCtx, result: &PksResult<()>) {
        let op_str = wal_op_to_audit_str(&ctx.op_type);
        if op_str.is_empty() {
            return;
        }
        let log_ctx = LogContext {
            agent_id: "system".into(),
            operation: op_str.into(),
            table: ctx.table.clone(),
            filters: HashMap::new(),
            result: if result.is_ok() { "success" } else { "error" }.into(),
            rows_affected: 0,
            trace_id: None,
            ip: None,
            extend: None,
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
}
// ── 审计取值钩子（架构目标：Old/New Value 在 after_wal 同步取值）────────

/// 审计取值钩子：在 `after_wal` 同步读 Old Value + 组 New Value → 扔异步审计队列。
///
/// 架构目标（architecture.md §"审计日志"）：审计要记 Old/New Value，但"读旧值"
/// 必须在数据被覆盖**之前**完成——`after_wal` 正是这个时机（WAL 刚落盘、数据
/// 还没被 apply 覆盖）。此钩子解决"begin_ts 旧值 ≠ 实际被覆盖值"的并发难题。
///
/// **与现有路径的关系**：executor 的 dispatch_post 已捕获 Old/New Value（经
/// DsqpResponse.old_values/new_values）；本钩子是 `after_wal` 时机的叠加触发，
/// 用于分布式 apply 路径（Follower 回放时 executor dispatch 不走，但 after_wal 钩子走）。
pub struct AuditValueHook {
    audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
    storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl AuditValueHook {
    pub fn new(
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
        storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
    ) -> Self {
        Self {
            audit_manager,
            storage,
        }
    }
}

impl PksHook for AuditValueHook {
    fn name(&self) -> &'static str {
        "audit_value"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        use crate::storage::wal::WalOpType;
        // 仅 Insert/Update/Delete 有数据变更；DDL/事务控制跳过。
        let op = match ctx.op_type {
            WalOpType::Insert => "insert",
            WalOpType::Update => "update",
            WalOpType::Delete => "delete",
            _ => return,
        };
        // D9：Old/New Value 捕获抽成公共 helper（CdcHook 共享，避免重复造轮子）。
        let (old_value, new_value) = capture_old_new(ctx, &self.storage);
        // 扔异步审计队列（audit_manager 内部 channel → writer 线程 → __audit_log 表 + SM3 链）。
        let principal_id = ctx
            .principal
            .as_ref()
            .map(|p| p.id.as_str())
            .unwrap_or("system");
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), serde_json::json!(ctx.key));
        // P2 提前落地（身份组追责链）：agent 操作时 extend 记 on_behalf_of
        // （所属用户身份）——与 AuditLeaderHook 同语义，表内审计同样可追责。
        let extend = on_behalf_of_extend(ctx.principal.as_ref());
        let input = crate::protocol::audit_log::AuditInput {
            operation: op,
            table: &ctx.table,
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: extend.as_ref(),
            old_value: old_value.as_ref(),
            new_value: new_value.as_ref(),
        };
        // 🟡-1 修复：审计落盘失败不阻塞主路径，但需可观测，避免合规证据悄悄丢失。
        if let Err(e) = self.audit_manager.audit(principal_id, input) {
            tracing::error!(
                error = %e,
                "AuditValueHook audit write failed (after_wal), compliance evidence lost"
            );
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::error::PksError;
    use crate::storage::wal::WalOpType;

    /// 记录型 logger（LogContext Clone 捕获到互斥队列）
    struct RecLogger(std::sync::Mutex<Vec<LogContext>>);
    impl WriteLogger for RecLogger {
        fn log_write(&self, ctx: &LogContext) {
            self.0.lock().unwrap().push(ctx.clone());
        }
    }

    fn rec() -> Arc<RecLogger> {
        Arc::new(RecLogger(std::sync::Mutex::new(Vec::new())))
    }

    fn captured(l: &RecLogger) -> Vec<LogContext> {
        l.0.lock().unwrap().clone()
    }

    /// Leader 层：DML 三型 op 映射 + principal id 作 agent + 多 logger 广播
    #[test]
    fn audit_leader_op_matrix_multi_logger() {
        let l1 = rec();
        let l2 = rec();
        let hook = AuditLeaderHook::new(vec![
            Arc::clone(&l1) as Arc<dyn WriteLogger>,
            Arc::clone(&l2) as Arc<dyn WriteLogger>,
        ]);
        assert_eq!(hook.name(), "audit_leader");

        let mut c = HookCtx::request(WalOpType::Insert, "orders", 1);
        c.principal = Some(Arc::new(crate::auth::Principal::super_admin("alice")));
        c.op_type = WalOpType::Insert;
        hook.after_gate(&c);
        // Update / Delete 同路径
        hook.after_gate(&HookCtx::request(WalOpType::Update, "orders", 2));
        hook.after_gate(&HookCtx::request(WalOpType::Delete, "orders", 3));

        let got = captured(&l1);
        assert_eq!(got.len(), 3, "三型 DML 各记一条");
        assert_eq!(got[0].operation, "insert");
        assert_eq!(got[0].agent_id, "alice", "有 principal 时 agent=主体 id");
        assert_eq!(got[1].operation, "update");
        assert_eq!(got[2].operation, "delete");
        assert_eq!(got[2].result, "success", "after_gate 保守记 success");
        assert_eq!(captured(&l2).len(), 3, "多 logger 均应收广播");
    }

    /// Node 层：apply 结果 success/error 分态 + 非 DML op 早退 + agent 恒 system
    #[test]
    fn audit_node_result_states_and_ddl_skip() {
        let l = rec();
        let hook = AuditNodeHook::new(vec![Arc::clone(&l) as Arc<dyn WriteLogger>]);
        assert_eq!(hook.name(), "audit_node");

        hook.after_node(&HookCtx::request(WalOpType::Insert, "t", 1), &Ok(()));
        hook.after_node(
            &HookCtx::request(WalOpType::Update, "t", 2),
            &Err(PksError::InvalidOperation("apply failed".into())),
        );
        // 非用户 op（Checkpoint → wal_op_to_audit_str = ""）早退
        hook.after_node(&HookCtx::request(WalOpType::Checkpoint, "t", 3), &Ok(()));

        let got = captured(&l);
        assert_eq!(got.len(), 2, "Checkpoint 不产生审计");
        assert_eq!(got[0].result, "success");
        assert_eq!(got[1].result, "error", "apply 失败应记 error");
        assert_eq!(got[1].operation, "update");
        for g in &got {
            assert_eq!(g.agent_id, "system", "状态机层无请求上下文，恒 system");
        }
    }

    /// Value 层（after_wal）：DML 走 capture_old_new + audit 队列（未 attach
    /// 存储 fail-open 不 panic）；DDL/事务控制早退。
    #[test]
    fn audit_value_after_wal_fail_open_and_ddl_skip() {
        let hook = AuditValueHook::new(
            Arc::new(crate::protocol::audit_log::AuditLogManager::new()),
            crate::hooks::adapters::tests::StorageGetMock::empty(),
        );
        assert_eq!(hook.name(), "audit_value");

        // Insert 携带新值 → capture_old_new + audit()（未 attach 存储时 fail-open）
        let mut c = HookCtx::request(WalOpType::Insert, "t", 1);
        c.values = Some(vec![crate::storage::pks_backend::CompactValue::I64(9)]);
        hook.after_wal(&c);
        // Delete 无新值 → old=None 路径同队列
        hook.after_wal(&HookCtx::request(WalOpType::Delete, "t", 2));
        // Checkpoint 早退：零副作用
        hook.after_wal(&HookCtx::request(WalOpType::Checkpoint, "t", 3));
    }
}
