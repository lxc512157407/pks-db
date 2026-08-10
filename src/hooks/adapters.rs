//! 统一 `PksHook` 适配器：把横切能力（权限/新鲜度/审计/复制/热区/访问记录）
//! 直接实现为 `PksHook`，挂到 `HookRegistry` 的挂载点。
//!
//! 旧钩子体系（`HookManager` + `LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/
//! `ApplyBeforeHook`/`ApplyAfterHook` 四 trait + `DmlContext`/`ApplyContext`/
//! `BeforeAction`）已删除。本文件直接持有底层依赖（`Authorizer`/`WriteLogger`），
//! 在挂载点方法里内联等价逻辑，不再委托旧 impl。
//!
//! 保留 `WriteLogger`/`LogContext`（审计 logger 插件 trait，被本文件的审计适配器持有）。
//! `WalReplicationHook`（Raft 复制核心）仍在 `distributed/wal_hook.rs`，被 `RaftFlowHook` 包装。

use super::{GateAction, HookCtx, PksHook};
use crate::auth::leader_dml_hooks::{LogContext, WriteLogger};
use crate::auth::rbac::{AuthorizationContext, Authorizer};
use crate::auth::{map_wal_op_to_sensitivity, session};
use crate::distributed::types::AckLevel;
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::{PksError, PksResult};
use crate::storage::wal::WalEntry;

use std::collections::HashMap;
use std::sync::Arc;

// ── 辅助函数（原 leader_dml_hooks.rs，随旧 impl 一并内联至此）──────────

/// 取当前 Unix 秒（FreshnessHook 专用，避免直接依赖 sm9_auth::now_secs）。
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

/// WalOpType → DsqpOperation 映射（授权检查需要 DsqpOperation）。
///
/// CreateTable 无对应 DSQP 操作（建表走 API），系统权限检查待 P1。
fn map_wal_op_to_dsqp(op: &crate::storage::wal::WalOpType) -> Option<crate::protocol::DsqpOperation> {
    use crate::protocol::DsqpOperation;
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => Some(DsqpOperation::Insert),
        WalOpType::Update => Some(DsqpOperation::Update),
        WalOpType::Delete => Some(DsqpOperation::Delete),
        WalOpType::DropTable => Some(DsqpOperation::DropTable),
        WalOpType::CreateTable => None,
        _ => None,
    }
}

/// WalOpType → 审计操作字符串映射（只映射用户可见的 DML/DDL）。
fn wal_op_to_audit_str(op: &crate::storage::wal::WalOpType) -> &'static str {
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => "insert",
        WalOpType::Update => "update",
        WalOpType::Delete => "delete",
        WalOpType::CreateTable => "create_table",
        WalOpType::DropTable => "drop_table",
        _ => "",
    }
}

// ── 权限前置钩子（before_gate，可短路）──────────────────────────────

/// 权限前置钩子：检查 Principal 对 (op, table) 是否有写权限。
///
/// - Principal = None（未认证）→ ShortCircuit(PermissionDenied)（网络部署 fail-closed）
/// - 权限不足 → ShortCircuit(PermissionDenied)
/// - 通过 → Continue
///
/// 嵌入式无 auth：不注入此钩子，自然放行。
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
}

// ── 会话新鲜度前置钩子（before_gate，须挂在 AuthzHook 后）──────────────

/// 会话新鲜度前置钩子：SM9 会话的"距上次完整验签多久"是否在敏感度窗口内。
///
/// # 行为（非破坏）
///
/// - **无 task-local `AuthSnapshot`**（API Key / 嵌入式无 auth）→ `Continue`。
///   新鲜度是 SM9 会话的专属约束，非 SM9 路径不强制。
/// - **操作不在分级表**（`map_wal_op_to_sensitivity` 返回 `None`）→ `Continue`。
/// - **`Fresh`**（在窗口内）→ `Continue`。
/// - **`Stale`**（超窗口）→ `ShortCircuit(PermissionDenied)`，提示客户端重签。
///
/// # 挂载顺序
///
/// 必须挂在 [`AuthzHook`] **之后**（先验权限，再验新鲜度）——权限拒绝
/// 比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
pub struct FreshnessHook;

impl FreshnessHook {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FreshnessHook {
    fn default() -> Self {
        Self::new()
    }
}

impl PksHook for FreshnessHook {
    fn name(&self) -> &'static str {
        "freshness"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 1. SM9 路径才有新鲜度快照；API Key/嵌入式无 task-local → 放行
        let Some(snapshot) = crate::auth::principal_context::current_auth() else {
            return GateAction::Continue;
        };
        // 2. 操作敏感度分级；非用户写（Checkpoint/事务控制）不约束
        let Some(sensitivity) = map_wal_op_to_sensitivity(&ctx.op_type) else {
            return GateAction::Continue;
        };
        // 3. 纯本地窗口计算（不查 SessionStore，读 task-local 快照）
        let now = freshness_now_secs();
        match snapshot.check(sensitivity, now) {
            session::FreshnessResult::Fresh => GateAction::Continue,
            session::FreshnessResult::Expired => {
                // 理论不可达：会话 TTL 在 issue/get 时已校验；防御性短路
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "会话已过期，请重新 SM9 认证（session={}）",
                    snapshot.session_id
                ))))
            }
            session::FreshnessResult::Stale { since_auth, window } => {
                tracing::info!(
                    principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
                    op = ?ctx.op_type,
                    sensitivity = ?sensitivity,
                    since_auth,
                    window,
                    session = %snapshot.session_id,
                    "新鲜度门：敏感操作距上次验签超窗，要求重签"
                );
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "操作 {:?} 需更近的 SM9 验签（距上次 {}s > 窗口 {}s），请重签刷新会话",
                    ctx.op_type, since_auth, window
                ))))
            }
        }
    }
}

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
            extend: None,
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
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
        // 🟡-1 修复：审计落盘失败不阻塞主路径，但需可观测，避免合规证据悄悄丢失。
        if let Err(e) = self.audit_manager.audit(principal_id, input) {
            tracing::error!(
                error = %e,
                "AuditValueHook 审计写入失败（after_wal，合规证据丢失）"
            );
        }
    }
}

/// D9：Old/New Value 公共捕获函数——审计钩子与 CDC 钩子共享，避免重复造轮子。
///
/// 在 `after_wal` 时机调用（WAL 已落盘、数据尚未被 apply 覆盖）：
/// - **Old Value**：从存储同步读（此刻旧值还在，时机天然正确）。读失败记 None（fail-open）。
/// - **New Value**：从 `ctx.values`（leader_dml 已传入）。Delete 无新值。
///
/// 返回 `(Option<old>, Option<new>)`，调用方按需使用。
pub(crate) fn capture_old_new(
    ctx: &HookCtx,
    storage: &Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    use crate::storage::wal::WalOpType;
    // Old Value：此刻数据还没被 apply 覆盖，get 拿到的是即将被覆盖的旧值。
    let old_value = match storage.get(&ctx.table, ctx.key) {
        Ok(Some(row)) => Some(row_to_json_value(&row)),
        _ => None,
    };
    // New Value：Insert/Update 有新值（从 ctx.values）；Delete 无新值。
    let new_value = if ctx.op_type == WalOpType::Delete {
        None
    } else {
        ctx.values.as_ref().map(|v| values_to_json_value(v))
    };
    (old_value, new_value)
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

// ── CDC 钩子（after_wal，D9 跨节点变更事件流）──────────────────────────

/// CDC 钩子：在 `after_wal` 把数据变更（含真实 New Value 载荷）投递到 CDC 管理器。
///
/// **为何用钩子而非独立的 WAL 转换路径**：原 CDC 管道（`runtime.rs` cdc_cb）从
/// `WalEntry` 转换事件，但 WAL 不存完整行——`CdcEvent.after` 恒空。`after_wal` 钩子
/// 挂载点在数据被 apply 覆盖前，通过 `ctx.values` 拿到真实新值。这与
/// `AuditValueHook` 是同一时机、同一捕获逻辑——故共享 `capture_old_new` helper。
///
/// **统一入库**：CDC 变更走与审计相同的 PksHook 管道，不另起旁路，符合插件优先范式。
/// 管理器经 builder 注入；未注入时本钩子 no-op（cdc_enabled=false 场景）。
pub struct CdcHook {
    cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
    /// Old Value 捕获用的存储后端（与 AuditValueHook 同源）。
    storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl CdcHook {
    pub fn new(
        cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
        storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
    ) -> Self {
        Self {
            cdc_manager,
            storage,
        }
    }
}

impl PksHook for CdcHook {
    fn name(&self) -> &'static str {
        "cdc"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        use crate::protocol::event::{ChangeEvent, ChangeEventType};
        use crate::storage::wal::WalOpType;
        // 仅 Insert/Update/Delete 产生变更事件；DDL/事务控制跳过。
        let change_type = match ctx.op_type {
            WalOpType::Insert => ChangeEventType::Insert,
            WalOpType::Update => ChangeEventType::Update,
            WalOpType::Delete => ChangeEventType::Delete,
            _ => return,
        };
        // D9：复用公共捕获——拿真实 New Value 作 after 载荷（WAL 路径拿不到的）。
        // Delete 的 after 用 Old Value（被删行），便于消费者知道删了什么。
        let (old_value, new_value) = capture_old_new(ctx, &self.storage);
        let data: std::collections::HashMap<String, serde_json::Value> =
            new_value.or(old_value)
                .and_then(|v| match v {
                    serde_json::Value::Object(map) => Some(map.into_iter().collect()),
                    other => {
                        let mut m = std::collections::HashMap::new();
                        m.insert("value".to_string(), other);
                        Some(m)
                    }
                })
                .unwrap_or_default();
        let event = ChangeEvent {
            event_type: change_type,
            table: ctx.table.clone(),
            id: ctx.key,
            data,
            timestamp: ctx.lsn.unwrap_or_else(|| {
                use std::time::{SystemTime, UNIX_EPOCH};
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }),
        };
        // 投递到本地 observer（供本节点 CdcStream 消费者拉取）。
        self.cdc_manager.dispatch_local(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Principal;
    use crate::hooks::HookRegistry;
    use crate::storage::wal::WalOpType;

    #[test]
    fn authz_hook_allows_super_admin_through_deny_all() {
        // DenyAllAuthorizer 是 fail-closed 占位：非超管一律拒绝，但超管总可通过
        //（防止锁死后无人能操作）。无认证场景由下一条测试覆盖。
        let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
        let mut ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        ctx.principal = Some(Arc::new(Principal::super_admin("admin")));
        assert!(matches!(
            hook.before_gate(&ctx),
            GateAction::Continue
        ));
    }

    #[test]
    fn authz_hook_denies_when_no_principal() {
        // 无 principal（None）→ fail-closed 短路
        let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        assert!(matches!(
            hook.before_gate(&ctx),
            GateAction::ShortCircuit(_)
        ));
    }

    #[test]
    fn freshness_hook_passes_without_snapshot() {
        let hook = FreshnessHook::new();
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let action = hook.before_gate(&ctx);
        assert!(matches!(action, GateAction::Continue));
    }

    /// D-session-gate: FreshnessHook 放行窗口内的 Write，拦截超窗 Stale Write，
    /// 且不影响 Read（Read 窗口=None 永远 Fresh）。
    ///
    /// AuthSnapshot 经 `scope_with_auth` 注入 task-local，FreshnessHook.before_gate
    /// 通过 `current_auth()` 同步读取。
    #[tokio::test]
    async fn freshness_hook_blocks_stale_write() {
        use crate::auth::{scope_with_auth, AuthSnapshot};
        use crate::auth::session::{OpSensitivity, SessionPolicy};

        let hook = FreshnessHook::new();

        // ─── 场景 1：Write 在 30min 窗口内 → Fresh → 放行 ───
        let now = freshness_now_secs();
        let fresh_snapshot = AuthSnapshot {
            session_id: "sess-fresh".into(),
            last_auth: now, // 刚验签
            policy: SessionPolicy::default(), // Write 窗口 = 30min
        };
        let ctx_write = HookCtx::request(WalOpType::Insert, "t", 1);
        let action = scope_with_auth(None, Some(fresh_snapshot), async {
            hook.before_gate(&ctx_write)
        })
        .await;
        assert!(
            matches!(action, GateAction::Continue),
            "窗口内的 Write 应放行"
        );

        // ─── 场景 2：Write 超过 30min 窗口 → Stale → 短路 ───
        let stale_snapshot = AuthSnapshot {
            session_id: "sess-stale".into(),
            last_auth: now.saturating_sub(31 * 60), // 31 分钟前验签
            policy: SessionPolicy::default(),
        };
        let ctx_write2 = HookCtx::request(WalOpType::Update, "t", 2);
        let action = scope_with_auth(None, Some(stale_snapshot), async {
            hook.before_gate(&ctx_write2)
        })
        .await;
        match action {
            GateAction::ShortCircuit(Err(crate::error::PksError::PermissionDenied(msg))) => {
                assert!(
                    msg.contains("重签") || msg.contains("新鲜"),
                    "拒绝信息应提示重签/新鲜度，实际: {}",
                    msg
                );
            }
            other => panic!("超窗 Write 应 ShortCircuit(PermissionDenied)，实际: {:?}", other),
        }

        // ─── 场景 3：Read 不受新鲜度约束（read_window_secs=None → 永远 Fresh） ───
        //    用超窗的同一 snapshot，但通过 map_wal_op_to_sensitivity：
        //    WalOpType 中没有 Read（Read 走查询路径不经 leader_dml），此处验证
        //    非用户写操作（如 Checkpoint → sensitivity=None → 放行）不受影响。
        let stale_snapshot2 = AuthSnapshot {
            session_id: "sess-stale2".into(),
            last_auth: now.saturating_sub(31 * 60),
            policy: SessionPolicy::default(),
        };
        let ctx_checkpoint = HookCtx::request(WalOpType::Checkpoint, "t", 3);
        let action = scope_with_auth(None, Some(stale_snapshot2), async {
            hook.before_gate(&ctx_checkpoint)
        })
        .await;
        assert!(
            matches!(action, GateAction::Continue),
            "非用户写（Checkpoint）不受新鲜度约束，应放行"
        );

        // 编译期确认 OpSensitivity 可用（防止 dead import warning）
        let _ = OpSensitivity::Write;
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
        let reg = HookRegistry::new().with(Arc::new(FreshnessHook::new()));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        assert!(reg.run_before_gate(&ctx).is_none()); // 放行
    }

    /// D9：CdcHook 接线验证——cdc_manager.set_local_observer + dispatch_local
    /// 使 create_stream 读到非空流（修复原"observer 从未注入→空流"的死代码）。
    #[test]
    fn cdc_manager_dispatch_local_feeds_stream() {
        use crate::distributed::cdc::DistributedCdcManager;
        use crate::distributed::types::NodeId;
        use crate::protocol::event::{ChangeEvent, ChangeEventType};
        use crate::storage::observer::ObserverSystem;

        let mgr = Arc::new(DistributedCdcManager::new(NodeId::new(1)));
        let obs = Arc::new(ObserverSystem::new());
        mgr.set_local_observer(Arc::clone(&obs));

        // dispatch_local 把事件写入 observer event_buffer
        mgr.dispatch_local(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "users".into(),
            id: 42,
            data: std::collections::HashMap::new(),
            timestamp: 100,
        });

        // create_stream 应读到刚投递的事件（slot 注入生效，不再回退空流）
        let stream = mgr.create_stream("test-consumer");
        let _ = stream; // 验证 create_stream 不 panic
        // 事件已被 dispatch 到 local_observer（pull_events 按 timestamp > since 过滤）
        let buffered = obs.pull_events("users", 0, 10);
        assert_eq!(buffered.len(), 1, "应投递 1 条变更事件");
        assert_eq!(buffered[0].id, 42);
    }
}
