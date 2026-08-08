//! 旧钩子插件 → 统一 `PksHook` 的适配器（平替期，增量并存）。
//!
//! 每个适配器包装一个现有的旧 trait 实现（`AuthzBeforeHook`/`FreshnessBeforeHook`/
//! `AuditLeaderAfterHook`/`AuditApplyHook`/`WalReplicationHook`），实现 `PksHook`，
//! 把 `HookCtx` 转成旧的 `DmlContext`/`ApplyContext` 后委托给被包装对象。
//!
//! **目的**：新 `HookRegistry` 能跑现有插件，旧插件代码与调用点不改；
//! 验证等价后再逐步把旧 trait 迁出（详见 `hook-system-design.md` §7）。
//!
//! 注意：本文件只做"薄适配"——不复制旧插件逻辑，全部委托。

use super::{GateAction, HookCtx, PksHook};
use crate::auth::leader_dml_hooks::{
    ApplyAfterHook, ApplyContext, AuditApplyHook, AuditLeaderAfterHook, AuthzBeforeHook,
    BeforeAction, DmlContext, FreshnessBeforeHook, LeaderDmlAfterHook, LeaderDmlBeforeHook,
};
use crate::distributed::types::AckLevel;
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::PksResult;
use crate::storage::wal::WalEntry;

use std::sync::Arc;

// ── HookCtx → 旧 Context 的转换 ───────────────────────────────────────

impl HookCtx {
    /// 转成请求层旧 Context（③闸门/④WAL，Leader 路径）。
    /// 用于委托给 `LeaderDmlBeforeHook`/`LeaderDmlAfterHook`。
    pub(crate) fn to_dml_ctx(&self) -> DmlContext {
        DmlContext {
            op_type: self.op_type,
            table: self.table.clone(),
            key: self.key,
            principal: self.principal.clone(),
        }
    }

    /// 转成状态机层旧 Context（节点前/后，Leader+Follower）。
    /// 用于委托给 `ApplyBeforeHook`/`ApplyAfterHook`。lsn 缺失时用 0。
    pub(crate) fn to_apply_ctx(&self) -> ApplyContext {
        ApplyContext {
            lsn: self.lsn.unwrap_or(0),
            op_type: self.op_type,
            table: self.table.clone(),
            key: self.key,
        }
    }
}

/// 旧 `BeforeAction` → 新 `GateAction`。
fn before_to_gate(action: BeforeAction) -> GateAction {
    match action {
        BeforeAction::Continue => GateAction::Continue,
        BeforeAction::ShortCircuit(r) => GateAction::ShortCircuit(r),
    }
}

// ── 权限前置钩子适配器 ────────────────────────────────────────────────

/// `AuthzBeforeHook` → `PksHook`（override `before_gate`）。
pub struct AuthzHook {
    inner: AuthzBeforeHook,
}

impl AuthzHook {
    pub fn new(inner: AuthzBeforeHook) -> Self {
        Self { inner }
    }
}

impl PksHook for AuthzHook {
    fn name(&self) -> &'static str {
        "authz"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let dml = ctx.to_dml_ctx();
        before_to_gate(LeaderDmlBeforeHook::before(&self.inner, &dml))
    }
}

// ── 会话新鲜度前置钩子适配器 ──────────────────────────────────────────

/// `FreshnessBeforeHook` → `PksHook`（override `before_gate`，须挂在 AuthzHook 后）。
pub struct FreshnessHook {
    inner: FreshnessBeforeHook,
}

impl FreshnessHook {
    pub fn new(inner: FreshnessBeforeHook) -> Self {
        Self { inner }
    }
}

impl PksHook for FreshnessHook {
    fn name(&self) -> &'static str {
        "freshness"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let dml = ctx.to_dml_ctx();
        before_to_gate(LeaderDmlBeforeHook::before(&self.inner, &dml))
    }
}

// ── 请求层审计后置钩子适配器 ──────────────────────────────────────────

/// `AuditLeaderAfterHook` → `PksHook`。
///
/// 旧实现挂在 leader_dml 后（即 ③闸门后/④WAL前）。新架构里它映射到 `after_gate`
/// （闸门已通过、WAL 前的"放行了什么"观测点）。
pub struct AuditLeaderHook {
    inner: AuditLeaderAfterHook,
}

impl AuditLeaderHook {
    pub fn new(inner: AuditLeaderAfterHook) -> Self {
        Self { inner }
    }
}

impl PksHook for AuditLeaderHook {
    fn name(&self) -> &'static str {
        "audit_leader"
    }
    fn after_gate(&self, ctx: &HookCtx) {
        // 注意：旧 after 接收 result；after_gate 当前不传 result。
        // leader_dml 后置审计关心的是"操作尝试结果"，用 Ok 作为保守值——
        // 真正的最终结果审计在 after_node（AuditNodeHook），那时有 apply 结果。
        let dml = ctx.to_dml_ctx();
        LeaderDmlAfterHook::after(&self.inner, &dml, &Ok(()));
    }
}

// ── 状态机层审计后置钩子适配器 ────────────────────────────────────────

/// `AuditApplyHook` → `PksHook`（override `after_node`）。
pub struct AuditNodeHook {
    inner: AuditApplyHook,
}

impl AuditNodeHook {
    pub fn new(inner: AuditApplyHook) -> Self {
        Self { inner }
    }
}

impl PksHook for AuditNodeHook {
    fn name(&self) -> &'static str {
        "audit_node"
    }
    fn after_node(&self, ctx: &HookCtx, result: &PksResult<()>) {
        let apply = ctx.to_apply_ctx();
        ApplyAfterHook::after_apply(&self.inner, &apply, result)
    }
}

// ── Raft 复制钩子适配器 ───────────────────────────────────────────────

/// `WalReplicationHook` → `PksHook`（override `on_batch` + `is_leader`/`leader_addr`）。
///
/// `on_batch` = Raft flow（攒成批量后发 AppendEntries，可失败）。
/// `is_leader`/`leader_addr` 是 Raft 路由查询，保留为 trait 方法（非事件钩子）。
pub struct RaftFlowHook {
    inner: Arc<dyn WalReplicationHook>,
}

impl RaftFlowHook {
    pub fn new(inner: Arc<dyn WalReplicationHook>) -> Self {
        Self { inner }
    }
}

impl PksHook for RaftFlowHook {
    fn name(&self) -> &'static str {
        "raft_flow"
    }
    fn on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> {
        self.inner.on_batch_flushed(entries, ack)
    }
    fn is_leader(&self) -> bool {
        self.inner.is_leader()
    }
    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.inner.leader_addr()
    }
}

// ── 热区注册钩子（架构目标：热区注册提到 after_wal）──────────────────

/// 热区注册钩子：在 `after_wal` 把刚写入的 (table, key) 注册进热区。
///
/// 架构目标（architecture.md）：热区注册从 PaxBackend 深处（每个 insert/update/delete
/// 内部）提至 `after_wal` 钩子——写入瞬间（WAL 落盘后）即注册，读路径直接命中热区
/// 不必穿透到 PaxBackend。
///
/// **幂等性**：PaxBackend 深处的 `register` 调用保留（register 只刷新 ref/TTL，
/// 重复调用无害）；本钩子是叠加触发，两条路径都注册保证热区不漏。
pub struct HotRegionHook {
    hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>,
}

impl HotRegionHook {
    pub fn new(hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>) -> Self {
        Self { hot_region }
    }
}

impl PksHook for HotRegionHook {
    fn name(&self) -> &'static str {
        "hot_region"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        // 仅对用户数据写（Insert/Update/Delete）注册；DDL/Checkpoint/事务控制等跳过。
        use crate::storage::wal::WalOpType;
        match ctx.op_type {
            WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
                self.hot_region.register(&ctx.table, ctx.key);
            }
            _ => {}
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
        // 同步读 Old Value（此刻数据还没被 apply 覆盖，时机天然正确）。
        // get 返回 Row → 转 JSON Value。读失败（表不存在等）记 None（fail-open）。
        let old_value = match self.storage.get(&ctx.table, ctx.key) {
            Ok(Some(row)) => Some(row_to_json_value(&row)),
            _ => None,
        };
        // 组 New Value（从 ctx.values，已由 leader_dml 传入）。
        // Insert/Update 有新值；Delete 无新值。
        let new_value = if ctx.op_type == WalOpType::Delete {
            None
        } else {
            ctx.values.as_ref().map(|v| values_to_json_value(v))
        };
        // 扔异步审计队列（audit_manager 内部 channel → writer 线程 → __audit_log 表 + SM3 链）。
        let principal_id = ctx
            .principal
            .as_ref()
            .map(|p| p.id.as_str())
            .unwrap_or("system");
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), serde_json::json!(ctx.key));
        let input = crate::protocol::audit_log::AuditInput {
            operation: op,
            table: &ctx.table,
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: old_value.as_ref(),
            new_value: new_value.as_ref(),
        };
        let _ = self.audit_manager.audit(principal_id, input);
    }
}

/// Row → serde_json::Value（Object，字段名→值）。
fn row_to_json_value(row: &crate::storage::pks_backend::Row) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, name) in row.field_names.iter().enumerate() {
        if let Some(val) = row.values.get(i) {
            map.insert(name.clone(), val.to_json_value());
        }
    }
    serde_json::Value::Object(map)
}

/// &[CompactValue] → serde_json::Value（按 entity_graph 字段名映射；无 schema 时用 index_0, index_1...）。
fn values_to_json_value(values: &[crate::storage::pks_backend::types::CompactValue]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, val) in values.iter().enumerate() {
        map.insert(format!("col_{}", i), val.to_json_value());
    }
    serde_json::Value::Object(map)
}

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
        let who = ctx
            .principal_id
            .as_deref()
            .unwrap_or(&ctx.agent_id);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Principal;
    use crate::hooks::HookRegistry;
    use crate::storage::wal::WalOpType;

    #[test]
    fn authz_hook_adapts_before_gate() {
        // DenyAll：任何 principal 都被拒。验证适配器把 before_gate 委托到旧 before。
        let authz = AuthzBeforeHook::new(std::sync::Arc::new(
            crate::auth::DenyAllAuthorizer,
        ));
        let hook = AuthzHook::new(authz);
        let mut ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        ctx.principal = Some(Arc::new(Principal::super_admin("admin")));
        let action = hook.before_gate(&ctx);
        // DenyAll → ShortCircuit
        assert!(matches!(action, GateAction::ShortCircuit(_)));
    }

    #[test]
    fn freshness_hook_adapts_and_passes_without_snapshot() {
        let hook = FreshnessHook::new(FreshnessBeforeHook::new());
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let action = hook.before_gate(&ctx);
        assert!(matches!(action, GateAction::Continue));
    }

    #[test]
    fn raft_flow_hook_delegates_on_batch_and_routing() {
        use crate::distributed::wal_hook::NoopReplicationHook;
        let hook = RaftFlowHook::new(Arc::new(NoopReplicationHook));
        // Noop：on_batch Ok，is_leader 默认 true（适配器默认），leader_addr None
        assert!(hook.on_batch(&[], AckLevel::LeaderOnly).is_ok());
        assert!(hook.is_leader());
        assert!(hook.leader_addr().is_none());
    }

    #[test]
    fn registry_runs_adapted_hooks() {
        // 端到端：把适配器注册进 registry，跑一遍 run_before_gate。
        let reg = HookRegistry::new().with(Arc::new(FreshnessHook::new(FreshnessBeforeHook::new())));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        assert!(reg.run_before_gate(&ctx).is_none()); // 放行
    }
}
