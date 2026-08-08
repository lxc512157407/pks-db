//! DML 钩子机制 —— 管道-过滤器架构（分层钩子）
//!
//! 在 DML 的两个执行点插入钩子链，把权限/审计/限流/CDC 等横切关注点从核心逻辑解耦。
//! 核心逻辑（leader_dml 写 WAL、apply_wal_entry 写存储）完全不变，钩子挂边上。
//!
//! # 分层设计（关键：解决 Follower 回放绕过 leader_dml 的问题）
//!
//! ```text
//! 请求路径（仅 Leader）:
//!   leader_dml(op, table, key, values):
//!     ① 构造 DmlContext（含 Principal）
//!     ② 【请求层·前置钩子】leader_dml_before_hooks:
//!          Continue    → 继续
//!          ShortCircuit → 直接返回，不进 WAL/Raft（权限拒绝用这个）
//!     ③ 【核心】构造 WalEntry → Raft 复制
//!     ④ 【请求层·后置钩子】leader_dml_after_hooks（仅成功/失败通知）
//!
//! 应用路径（Leader 提交后 + Follower 回放，共用 apply_wal_entry）:
//!   apply_wal_entry(entry):
//!     ⑤ 【状态机层·前置钩子】apply_before_hooks（不可短路，只读/审计）
//!     ⑥ 【核心】写存储引擎
//!     ⑦ 【状态机层·后置钩子】apply_after_hooks（CDC/缓存失效/事件发布）
//! ```
//!
//! # 为什么分层
//!
//! - **请求层钩子**（leader_dml）：只在 Leader 执行，有请求上下文（Principal），
//!   可短路。权限/限流挂这——Follower 回放的是已通过多数派的日志，无需重复检查。
//! - **状态机层钩子**（apply_wal_entry）：Leader + Follower 都执行，没有请求上下文
//!   （回放时无 Principal），不可短路。审计/CDC/缓存失效挂这——关心最终状态。
//!
//! 审计去重：同一 lsn 的 entry 在 Leader 和每个 Follower 各 apply 一次，状态机层
//! 审计钩子需按 lsn 去重（Leader 记一次即可，或幂等写入审计表）。
//!
//! # Principal 来源
//!
//! 请求层 DmlContext 的 principal 从 [`principal_context::current()`]（task-local）取。
//! HTTP 边界认证后用 session_id 查 [`SessionStore`] 得 Principal，scope 进 task-local。
//! 状态机层无 Principal（回放无请求上下文）。

use crate::error::{PksError, PksResult};
use crate::storage::wal::{WalEntry, WalOpType};

use std::collections::HashMap;
use std::sync::Arc;

use super::{AuthorizationContext, Authorizer, Principal};
use crate::protocol::audit_log::{AuditInput, AuditLogManager};

// ── 上下文 ────────────────────────────────────────────────────────────

/// 取当前 Unix 秒（FreshnessBeforeHook 专用，避免直接依赖 sm9_auth::now_secs）。
///
/// crypto-gm 关闭时 sm9_auth 模块整体不编译，此处用纯系统时钟兜底。
#[cfg(feature = "crypto-gm")]
fn freshness_now_secs() -> u64 {
    crate::auth::sm9_auth::now_secs()
}
#[cfg(not(feature = "crypto-gm"))]
fn freshness_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 请求层执行上下文（leader_dml 前置/后置钩子共享，含 Principal）
#[derive(Debug, Clone)]
pub struct DmlContext {
    pub op_type: WalOpType,
    pub table: String,
    pub key: i64,
    /// 已验证身份（从 task-local；None = 未认证/匿名/嵌入式无 auth）
    pub principal: Option<Arc<Principal>>,
}

/// 状态机层执行上下文（apply_wal_entry 前置/后置钩子，无 Principal）
///
/// 回放路径无请求上下文；身份信息（如需要）可从 WalEntry 的 data 扩展字段携带（P3）。
#[derive(Debug, Clone)]
pub struct ApplyContext {
    pub lsn: u64,
    pub op_type: WalOpType,
    pub table: String,
    pub key: i64,
}

impl ApplyContext {
    /// 从 WalEntry 构造
    pub fn from_entry(entry: &WalEntry) -> Self {
        Self {
            lsn: entry.lsn,
            op_type: entry.op_type,
            table: entry.table.clone(),
            key: entry.key,
        }
    }
}

// ── 决策 ──────────────────────────────────────────────────────────────

/// 请求层前置钩子决策（可短路）
///
/// 不 derive Clone（含 `PksResult`，而 `PksError` 非 Clone）；钩子链顺序消费。
#[derive(Debug)]
pub enum BeforeAction {
    /// 继续 leader_dml 核心流程
    Continue,
    /// 短路：直接返回此结果，**不进 WAL/Raft**（权限拒绝/限流熔断用这个）
    ShortCircuit(PksResult<()>),
}

// ── 请求层钩子 trait（leader_dml，Leader 执行，可短路）─────────────────

/// leader_dml 前置钩子（WAL 之前，可短路）
pub trait LeaderDmlBeforeHook: Send + Sync {
    fn before(&self, ctx: &DmlContext) -> BeforeAction;
}

/// leader_dml 后置钩子（WAL 之后，仅通知，不可短路）
pub trait LeaderDmlAfterHook: Send + Sync {
    fn after(&self, ctx: &DmlContext, result: &PksResult<()>);
}

// ── 状态机层钩子 trait（apply_wal_entry，Leader+Follower 都执行，不可短路）─

/// apply_wal_entry 前置钩子（写存储之前，不可短路，只读/审计/监控）
pub trait ApplyBeforeHook: Send + Sync {
    fn before_apply(&self, ctx: &ApplyContext);
}

/// apply_wal_entry 后置钩子（写存储之后，CDC/缓存失效/事件发布）
pub trait ApplyAfterHook: Send + Sync {
    fn after_apply(&self, ctx: &ApplyContext, result: &PksResult<()>);
}

// ── 日志上下文与插件 trait ─────────────────────────────────────────────

/// 写操作日志上下文（供 `WriteLogger` 插件消费）。
#[derive(Debug, Clone)]
pub struct LogContext {
    pub agent_id: String,
    pub operation: String,
    pub table: String,
    pub filters: HashMap<String, serde_json::Value>,
    pub result: String,
    pub rows_affected: u64,
    pub trace_id: Option<String>,
    pub ip: Option<String>,
    pub extend: Option<serde_json::Value>,
}

/// 写操作日志插件 trait（审计/合规/CDC/第三方日志）。
///
/// 参照权限系统 `Authorizer` 的插件化设计：内置 `AuditLogManagerLogger` 默认注册，
/// 用户/插件可通过 `PluginRegistry` 注入自定义实现（如写入 Kafka、Elasticsearch）。
pub trait WriteLogger: Send + Sync {
    fn log_write(&self, ctx: &LogContext);
}

/// 内置审计日志适配器：把 `LogContext` 转成 `AuditLogManager::audit()` 调用。
///
/// 使用 `Arc<AuditLogManager>` 而非 `&AuditLogManager`，满足 `WriteLogger` 的
/// `Send + Sync` 约束，可安全放入 `HookManager` 的插件链。
pub struct AuditLogManagerLogger {
    manager: Arc<AuditLogManager>,
}

impl AuditLogManagerLogger {
    pub fn new(manager: Arc<AuditLogManager>) -> Self {
        Self { manager }
    }
}

impl WriteLogger for AuditLogManagerLogger {
    fn log_write(&self, ctx: &LogContext) {
        let _ = self.manager.audit(
            &ctx.agent_id,
            AuditInput {
                operation: &ctx.operation,
                table: &ctx.table,
                filters: &ctx.filters,
                result: &ctx.result,
                rows_affected: ctx.rows_affected,
                trace_id: ctx.trace_id.as_deref(),
                ip: ctx.ip.as_deref(),
                extend: ctx.extend.as_ref(),
                old_value: None,
                new_value: None,
            },
        );
    }
}

/// 空操作日志插件（测试/降级用）。
#[derive(Default)]
pub struct NoopWriteLogger;

impl WriteLogger for NoopWriteLogger {
    fn log_write(&self, _ctx: &LogContext) {}
}

// ── 内置实现：权限前置钩子（请求层，拒绝即短路）─────────────────────────

/// 权限前置钩子：检查 Principal 对 (op, table) 是否有写权限。
///
/// - Principal = None（未认证）→ ShortCircuit(PermissionDenied)（网络部署 fail-closed）
/// - 权限不足 → ShortCircuit(PermissionDenied)
/// - 通过 → Continue
///
/// 嵌入式无 auth：不注入此钩子，自然放行。
pub struct AuthzBeforeHook {
    authorizer: Arc<dyn Authorizer>,
}

impl AuthzBeforeHook {
    pub fn new(authorizer: Arc<dyn Authorizer>) -> Self {
        Self { authorizer }
    }
}

impl LeaderDmlBeforeHook for AuthzBeforeHook {
    fn before(&self, ctx: &DmlContext) -> BeforeAction {
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                return BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(
                    "leader_dml 权限钩子：未认证请求被拒绝（fail-closed）".into(),
                )));
            }
        };
        let Some(op) = map_wal_op_to_dsqp(&ctx.op_type) else {
            return BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "leader_dml 权限钩子：未知操作类型 {:?}",
                ctx.op_type
            ))));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: ctx.table.clone(),
        };
        match self.authorizer.authorize(principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => BeforeAction::Continue,
            Ok(_) => BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "权限拒绝：{} 无权对 {} 执行 {:?}",
                principal.id, ctx.table, ctx.op_type
            )))),
            Err(e) => BeforeAction::ShortCircuit(Err(e)),
        }
    }
}

// ── 内置实现：会话新鲜度前置钩子（SM9 路径专属，请求层，可短路）──────────

/// `WalOpType` → 操作敏感度（决定需要多近的 SM9 完整验签）。
///
/// 与 [`crate::auth::session::OpSensitivity`] 对齐：
/// - `CreateTable` / `DropTable` → `Schema`（结构性破坏，需很新鲜的验签）
/// - `Insert` / `Update` / `Delete` → `Write`
/// - 其他（Begin/Commit/Checkpoint/...）→ `None`（非用户写，不强制新鲜度）
///
/// 返回 `None` 的操作（如内部 Checkpoint/CLR）跳过新鲜度检查——它们不是
/// 用户发起的破坏性写， freshness 门不约束系统内部操作。
pub fn map_wal_op_to_sensitivity(op: &WalOpType) -> Option<super::session::OpSensitivity> {
    use super::session::OpSensitivity;
    match op {
        WalOpType::CreateTable | WalOpType::DropTable => Some(OpSensitivity::Schema),
        WalOpType::Insert | WalOpType::Update | WalOpType::Delete => Some(OpSensitivity::Write),
        // 系统内部操作（事务控制 / 检查点 / 冷淘汰 / ACL / 分片变更）非用户破坏性写
        _ => None,
    }
}

/// 会话新鲜度前置钩子：SM9 会话的"距上次完整验签多久"是否在敏感度窗口内。
///
/// # 行为（非破坏）
///
/// - **无 task-local `AuthSnapshot`**（API Key / 嵌入式无 auth）→ `Continue`。
///   新鲜度是 SM9 会话的专属约束，非 SM9 路径不强制。
/// - **操作不在分级表**（`map_wal_op_to_sensitivity` 返回 `None`）→ `Continue`。
/// - **`Fresh`**（在窗口内）→ `Continue`。
/// - **`Stale`**（超窗口）→ `ShortCircuit(PermissionDenied)`，提示客户端重签。
///   注意：会话本身仍有效（TTL 内），仅敏感操作需更近的验签——客户端重做一次
///   SM9 握手（带原 session_id）即可 `refresh_auth` 续窗口，无需重新登录。
///
/// # 挂载顺序
///
/// 必须挂在 [`AuthzBeforeHook`] **之后**（先验权限，再验新鲜度）——权限拒绝
/// 比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
pub struct FreshnessBeforeHook;

impl FreshnessBeforeHook {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FreshnessBeforeHook {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaderDmlBeforeHook for FreshnessBeforeHook {
    fn before(&self, ctx: &DmlContext) -> BeforeAction {
        // 1. SM9 路径才有新鲜度快照；API Key/嵌入式无 task-local → 放行
        let Some(snapshot) = crate::auth::principal_context::current_auth() else {
            return BeforeAction::Continue;
        };
        // 2. 操作敏感度分级；非用户写（Checkpoint/事务控制）不约束
        let Some(sensitivity) = map_wal_op_to_sensitivity(&ctx.op_type) else {
            return BeforeAction::Continue;
        };
        // 3. 纯本地窗口计算（不查 SessionStore，读 task-local 快照）
        let now = freshness_now_secs();
        match snapshot.check(sensitivity, now) {
            super::session::FreshnessResult::Fresh => BeforeAction::Continue,
            super::session::FreshnessResult::Expired => {
                // 理论不可达：会话 TTL 在 issue/get 时已校验；防御性短路
                BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "会话已过期，请重新 SM9 认证（session={}）",
                    snapshot.session_id
                ))))
            }
            super::session::FreshnessResult::Stale { since_auth, window } => {
                tracing::info!(
                    principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
                    op = ?ctx.op_type,
                    sensitivity = ?sensitivity,
                    since_auth,
                    window,
                    session = %snapshot.session_id,
                    "新鲜度门：敏感操作距上次验签超窗，要求重签"
                );
                BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "操作 {:?} 需更近的 SM9 验签（距上次 {}s > 窗口 {}s），请重签刷新会话",
                    ctx.op_type, since_auth, window
                ))))
            }
        }
    }
}

// ── 内置实现：审计后置钩子（状态机层，Leader+Follower 都记）─────────────

/// 审计后置钩子（apply 层）：记录写操作的最终结果。
///
/// 注意去重：同一 lsn 在 Leader 和每个 Follower 各 apply 一次，状态机层
/// 审计钩子需按 lsn 去重（Leader 记一次即可，或幂等写入审计表）。
pub struct AuditApplyHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditApplyHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl ApplyAfterHook for AuditApplyHook {
    fn after_apply(&self, ctx: &ApplyContext, result: &PksResult<()>) {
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

/// 请求层审计后置钩子（leader_dml 后）：记录 DML 操作结果。
///
/// 与 `AuditApplyHook` 配合：请求层记带 Principal 的 DML 审计，
/// 状态机层记 DDL 和 Follower 回放审计。
pub struct AuditLeaderAfterHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditLeaderAfterHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl LeaderDmlAfterHook for AuditLeaderAfterHook {
    fn after(&self, ctx: &DmlContext, result: &PksResult<()>) {
        let op_str = match &ctx.op_type {
            WalOpType::Insert => "insert",
            WalOpType::Update => "update",
            WalOpType::Delete => "delete",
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
            result: if result.is_ok() { "success" } else { "error" }.into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
}

// ── 辅助 ──────────────────────────────────────────────────────────────

/// WalOpType → 审计操作字符串映射（只映射用户可见的 DML/DDL）。
fn wal_op_to_audit_str(op: &WalOpType) -> &'static str {
    match op {
        WalOpType::Insert => "insert",
        WalOpType::Update => "update",
        WalOpType::Delete => "delete",
        WalOpType::CreateTable => "create_table",
        WalOpType::DropTable => "drop_table",
        _ => "",
    }
}

/// WalOpType → DsqpOperation 映射（授权检查需要 DsqpOperation）
///
/// CreateTable 无对应 DSQP 操作（建表走 API），系统权限检查待 P1。
fn map_wal_op_to_dsqp(op: &WalOpType) -> Option<crate::protocol::DsqpOperation> {
    use crate::protocol::DsqpOperation;
    match op {
        WalOpType::Insert => Some(DsqpOperation::Insert),
        WalOpType::Update => Some(DsqpOperation::Update),
        WalOpType::Delete => Some(DsqpOperation::Delete),
        WalOpType::DropTable => Some(DsqpOperation::DropTable),
        WalOpType::CreateTable => None,
        _ => None,
    }
}

// ── HookManager：钩子链容器与执行器 ────────────────────────────────────

use parking_lot::RwLock;

/// 钩子管理器：持有四类钩子链 + 写日志插件链，按分层执行。
///
/// 注入方式：`RemoteShardBackend` 持有 `Arc<HookManager>`（请求层），
/// `PksDbStateMachine` 持有另一个（状态机层）。两者可共享同一份或独立配置。
pub struct HookManager {
    pub leader_before: RwLock<Vec<Arc<dyn LeaderDmlBeforeHook>>>,
    pub leader_after: RwLock<Vec<Arc<dyn LeaderDmlAfterHook>>>,
    pub apply_before: RwLock<Vec<Arc<dyn ApplyBeforeHook>>>,
    pub apply_after: RwLock<Vec<Arc<dyn ApplyAfterHook>>>,
    pub write_loggers: RwLock<Vec<Arc<dyn WriteLogger>>>,
}

impl Default for HookManager {
    fn default() -> Self {
        Self {
            leader_before: RwLock::new(Vec::new()),
            leader_after: RwLock::new(Vec::new()),
            apply_before: RwLock::new(Vec::new()),
            apply_after: RwLock::new(Vec::new()),
            write_loggers: RwLock::new(Vec::new()),
        }
    }
}

impl HookManager {
    pub fn new() -> Self {
        Self::default()
    }

    // 请求层：前置（可短路）。返回 Some(result) 表示短路，调用方应直接返回。
    pub fn run_leader_before(&self, ctx: &DmlContext) -> Option<PksResult<()>> {
        for hook in self.leader_before.read().iter() {
            match hook.before(ctx) {
                BeforeAction::Continue => {}
                BeforeAction::ShortCircuit(r) => return Some(r),
            }
        }
        None
    }

    // 请求层：后置（仅通知）
    pub fn run_leader_after(&self, ctx: &DmlContext, result: &PksResult<()>) {
        for hook in self.leader_after.read().iter() {
            hook.after(ctx, result);
        }
    }

    // 状态机层：前置（不可短路）
    pub fn run_apply_before(&self, ctx: &ApplyContext) {
        for hook in self.apply_before.read().iter() {
            hook.before_apply(ctx);
        }
    }

    // 状态机层：后置
    pub fn run_apply_after(&self, ctx: &ApplyContext, result: &PksResult<()>) {
        for hook in self.apply_after.read().iter() {
            hook.after_apply(ctx, result);
        }
    }

    // 写日志插件链
    pub fn run_write_loggers(&self, ctx: &LogContext) {
        for logger in self.write_loggers.read().iter() {
            logger.log_write(ctx);
        }
    }

    // builder 方法
    pub fn with_leader_before(mut self, h: Arc<dyn LeaderDmlBeforeHook>) -> Self {
        self.leader_before.write().push(h);
        self
    }
    pub fn with_leader_after(mut self, h: Arc<dyn LeaderDmlAfterHook>) -> Self {
        self.leader_after.write().push(h);
        self
    }
    pub fn with_apply_before(mut self, h: Arc<dyn ApplyBeforeHook>) -> Self {
        self.apply_before.write().push(h);
        self
    }
    pub fn with_apply_after(mut self, h: Arc<dyn ApplyAfterHook>) -> Self {
        self.apply_after.write().push(h);
        self
    }
    pub fn with_write_logger(mut self, logger: Arc<dyn WriteLogger>) -> Self {
        self.write_loggers.write().push(logger);
        self
    }

    // 构建后注入（用于审计钩子在 from_components 之后挂载）
    pub fn push_leader_after(&self, hook: Arc<dyn LeaderDmlAfterHook>) {
        self.leader_after.write().push(hook);
    }
    pub fn push_apply_after(&self, hook: Arc<dyn ApplyAfterHook>) {
        self.apply_after.write().push(hook);
    }
    pub fn push_write_logger(&self, logger: Arc<dyn WriteLogger>) {
        self.write_loggers.write().push(logger);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{DenyAllAuthorizer, PrincipalKind};

    fn dml_ctx(op: WalOpType, principal: Option<Principal>) -> DmlContext {
        DmlContext {
            op_type: op,
            table: "messages".into(),
            key: 1,
            principal: principal.map(Arc::new),
        }
    }

    #[test]
    fn authz_hook_denies_unauthenticated() {
        let hook = AuthzBeforeHook::new(Arc::new(DenyAllAuthorizer));
        let c = dml_ctx(WalOpType::Insert, None);
        match hook.before(&c) {
            BeforeAction::ShortCircuit(Err(PksError::PermissionDenied(_))) => {}
            other => panic!("未认证应短路拒绝，实际: {:?}", other),
        }
    }

    #[test]
    fn authz_hook_allows_super_admin() {
        let hook = AuthzBeforeHook::new(Arc::new(DenyAllAuthorizer));
        let c = dml_ctx(WalOpType::Insert, Some(Principal::super_admin("root")));
        assert!(matches!(hook.before(&c), BeforeAction::Continue));
    }

    #[test]
    fn audit_apply_hook_dispatches_to_loggers() {
        let hook = AuditApplyHook::new(vec![Arc::new(NoopWriteLogger)]);
        let ctx = ApplyContext {
            lsn: 42,
            op_type: WalOpType::Insert,
            table: "t".into(),
            key: 1,
        };
        hook.after_apply(&ctx, &Ok(()));
        hook.after_apply(
            &ctx,
            &Err(PksError::PermissionDenied("test".into())),
        );
    }

    #[test]
    fn audit_leader_after_hook_dispatches_to_loggers() {
        let hook = AuditLeaderAfterHook::new(vec![Arc::new(NoopWriteLogger)]);
        let ctx = dml_ctx(WalOpType::Insert, None);
        hook.after(&ctx, &Ok(()));
        hook.after(&ctx, &Err(PksError::PermissionDenied("test".into())));
    }

    #[test]
    fn hook_manager_leader_before_short_circuits() {
        let mgr = HookManager::new().with_leader_before(Arc::new(AuthzBeforeHook::new(
            Arc::new(DenyAllAuthorizer),
        )));
        // 未认证 → 短路
        let c = dml_ctx(WalOpType::Insert, None);
        assert!(mgr.run_leader_before(&c).is_some());
        // 超管 → 放行（None 表示不短路）
        let c = dml_ctx(WalOpType::Insert, Some(Principal::super_admin("root")));
        assert!(mgr.run_leader_before(&c).is_none());
    }

    #[test]
    fn hook_manager_apply_chain_runs_all() {
        let mgr = HookManager::new()
            .with_apply_after(Arc::new(AuditApplyHook::new(vec![
                Arc::new(NoopWriteLogger)
            ])));
        let ctx = ApplyContext {
            lsn: 1,
            op_type: WalOpType::Delete,
            table: "t".into(),
            key: 9,
        };
        // 不 panic 即通过
        mgr.run_apply_before(&ctx);
        mgr.run_apply_after(&ctx, &Ok(()));
    }

    #[test]
    fn hook_manager_leader_after_chain_runs_all() {
        let mgr = HookManager::new()
            .with_leader_after(Arc::new(AuditLeaderAfterHook::new(vec![
                Arc::new(NoopWriteLogger)
            ])));
        let ctx = dml_ctx(WalOpType::Update, None);
        mgr.run_leader_after(&ctx, &Ok(()));
        mgr.run_leader_after(&ctx, &Err(PksError::PermissionDenied("test".into())));
    }

    #[test]
    fn apply_context_from_entry() {
        let entry = WalEntry::new(100, 0, 0, WalOpType::Update, "users".into(), 7, vec![]);
        let ctx = ApplyContext::from_entry(&entry);
        assert_eq!(ctx.lsn, 100);
        assert_eq!(ctx.op_type, WalOpType::Update);
        assert_eq!(ctx.table, "users");
        assert_eq!(ctx.key, 7);
    }

    #[test]
    fn principal_in_dml_context() {
        let p = Principal {
            id: "agent-1".into(),
            kind: PrincipalKind::Agent,
            tenant_id: Some("t1".into()),
            roles: vec!["rw".into()],
            enabled: true,
        };
        let c = dml_ctx(WalOpType::Insert, Some(p.clone()));
        assert_eq!(c.principal.as_ref().unwrap().id, "agent-1");
        assert_eq!(c.principal.as_ref().unwrap().tenant_id.as_deref(), Some("t1"));
    }
}
