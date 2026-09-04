use crate::hooks::PksHook;
use std::sync::Arc;

// ── 访问记录钩子（②认证之前，凡到即记）──────────────────────────────

/// 访问记录钩子：在 `on_access` 把到达请求记进审计表（合规追溯）。
///
/// 架构目标（architecture.md §"三日志线"）：访问记录挂在认证**之前**——凡到达的请求
/// 都记，包括认证失败、权限被拒的；与 WAL（只记被接受的写）和审计日志（记值变更）
/// 是三条不同的线。本钩子记"谁/何时/调了什么/结果如何"，运维排查 + 合规追溯用。
///
/// **关键**：访问记录本质是"有人来访问了，还没验证"——`on_access` 在认证前触发，
/// 调用方在各阶段（attempt→auth_failed/rate_limited/success）重复触发本钩子。
pub struct AccessLogHook {
    audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
}

impl AccessLogHook {
    pub fn new(audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>) -> Self {
        Self { audit_manager }
    }
}

impl PksHook for AccessLogHook {
    fn name(&self) -> &'static str {
        "access_log"
    }
    fn on_access(&self, ctx: &super::AccessCtx, result: super::AccessResult) {
        // 主体优先用已验证的 principal_id（success 时有），否则用未验签的 agent_id（追溯用）。
        let who = ctx.principal_id.as_deref().unwrap_or(&ctx.agent_id);
        let _ = self.audit_manager.record_access(
            &ctx.method,
            &ctx.path,
            who,
            result.as_str(),
            None,
            ctx.ip.as_deref(),
        );
    }
}
