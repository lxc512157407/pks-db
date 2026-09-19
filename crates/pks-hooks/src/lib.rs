//! 统一钩子体系（PksHook）—— 管道-过滤器架构的横切面入口。
//!
//! 把写数据流 ③~节点 的九个挂载点统一成一个 `PksHook` trait + 一个 `HookRegistry`。
//! 横切关注点（权限/审计/热区/RLS/缓存失效/分片变更/性能探针）只 override 关心的方法，
//! 主路径不改。详见 [`docs/deep-dive/hook-system-design.md`]。
//!
//! # 挂载点 = 写数据流（architecture.md）
//!
//! ```text
//!   ③ 闸门 → before_gate (可短路) / after_gate
//!   ④ WAL  → before_wal / after_wal (热区注册 / 审计取值)
//!   ⑤ 攒批 → before_batch / on_batch (Raft flow) / after_batch
//!   节点   → before_node / after_node (观测/缓存失效/ACL/分片变更)
//! ```
//!
//! # 对称原则
//!
//! 钩子成对前后。每个环节都有 before/after 配对，默认全 noop。要测"WAL 写入耗时"
//! 就 override before_wal + after_wal，要测"闸门到节点总延迟"就 before_gate + after_node。
//!
//! # 命名约定（铁律）
//!
//! 一律 `before_x` / `after_x`（动词在前），禁止 `x_before` / `x_after`——
//! IDE 输入 `before_`/`after_` 即列出全部前后置钩子。
//! 唯一例外 `on_batch`：它是"执行"动作（返回 Result，可失败、可短路 Raft flow），
//! 不是 before/after 观测点，不参与配对。
//!
//! # 新旧并存（旧 trait 已基本清除）
//!
//! 本模块是统一 trait。原 4 个散落的 before/after trait
//! （`LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/`ApplyBeforeHook`/`ApplyAfterHook`
//! + `HookManager`）已删除，逻辑内联进 `pks-engine/src/hooks/adapters/` 的
//! PksHook 实现。
//!
//! 仅保留两个仍是"被包装对象"而非待迁出旧 trait：
//! - `WriteLogger`（`auth/leader_dml_hooks.rs`）：审计 logger 插件 trait，被本模块
//!   的审计适配器持有；
//! - `WalReplicationHook`（`distributed/wal_hook.rs`）：Raft 复制核心，被
//!   `RaftFlowHook` 包装。`on_batch` 挂载点有意走它（不接管关键路径）。

// Plan34 S1：本文件已 crate 化为 pks-hooks（仅依赖 pks-common + std）。
// 具体插件实现（依赖 distributed/engine/auth 内部件）已收编至
// `pks-engine/src/hooks/adapters/`（根 `src/hooks/` 仅余转发 shim）。
//
// AckLevel 已下沉 pks-common（Plan34 破环#10）：hooks 与 distributed 共引一份定义，
// cfg(not(distributed)) 的 fallback 枚举已删（原"关掉 distributed 时签名不变"的
// 绕环手段不再需要——hooks 不再依赖 distributed 模块）。

use pks_common::error::PksResult;
use pks_common::principal::Principal;
use pks_common::types::AckLevel;
use pks_common::value::CompactValue;
use pks_common::wal::{WalEntry, WalOpType};

use std::net::SocketAddr;
use std::sync::Arc;

// ── 统一上下文 ────────────────────────────────────────────────────────

/// 统一钩子上下文。不同挂载点填不同字段（可选）。
///
/// 合并了旧的 `DmlContext`（请求层，③④）+ `ApplyContext`（状态机层，节点前/后）+
/// `LogContext`（日志）。请求层有 principal/values，状态机层有 lsn。
#[derive(Debug, Clone)]
pub struct HookCtx {
    // ── 公共 ──
    /// 操作类型（Insert/Update/Delete/CreateTable/ShardConfigChange/...）。
    /// `after_node` 按 op_type 区分子事件（DDL 清缓存、分片变更、ACL 变更）。
    pub op_type: WalOpType,
    pub table: String,
    pub key: i64,

    // ── 请求层才有（③④，Leader 路径）──
    /// 已验证身份（task-local；None = 未认证/匿名/嵌入式无 auth/回放路径）。
    pub principal: Option<Arc<Principal>>,
    /// 新值（④取新值用，审计组 New Value）。
    pub values: Option<Vec<CompactValue>>,

    // ── 状态机层才有（节点前/后）──
    /// apply 时分配的 LSN；请求层无。
    pub lsn: Option<u64>,

    // ── Raft 路由信息（on_batch 用）──
    pub is_leader: Option<bool>,
    pub leader_addr: Option<SocketAddr>,
}

impl HookCtx {
    /// 请求层上下文（③闸门/④WAL，Leader 路径）。
    pub fn request(op_type: WalOpType, table: impl Into<String>, key: i64) -> Self {
        Self {
            op_type,
            table: table.into(),
            key,
            principal: pks_common::principal_ctx::current().map(Arc::new),
            values: None,
            lsn: None,
            is_leader: None,
            leader_addr: None,
        }
    }

    /// 从 WalEntry 构造状态机层上下文（节点前/后，Leader+Follower 共用）。
    pub fn from_entry(entry: &WalEntry) -> Self {
        Self {
            op_type: entry.op_type,
            table: entry.table.clone(),
            key: entry.key,
            principal: None,
            values: None,
            lsn: Some(entry.lsn.0),
            is_leader: None,
            leader_addr: None,
        }
    }
}

/// 闸门决策（`before_gate` 返回）。
#[derive(Debug)]
pub enum GateAction {
    /// 继续，进 WAL。
    Continue,
    /// 短路：直接返回此结果，**不进 WAL/Raft**（权限拒绝/限流/新鲜度过期用这个）。
    ShortCircuit(PksResult<()>),
}

/// 读路径决策（plan40 P0：`on_query`/`before_scan` 返回）。
///
/// 与 `GateAction` 同构但语义域不同：读路径短路不涉及 WAL，拒绝在
/// 查询执行前发生（访问记录已由 `on_access` 覆盖，无需重复记）。
#[derive(Debug)]
pub enum QueryAction {
    /// 继续，正常执行。
    Allow,
    /// 短路：拒绝本次查询（SQL 防火墙/限流配额/查询审计拦截用这个）。
    Deny(PksResult<()>),
}

/// plan40 P0 读路径钩子上下文：查询语句 + 目标表 + 主体。
///
/// `on_query` 时点（解析后、优化前）只有语句与表名，无行数/计划细节；
/// `before_scan` 复用同一 ctx（表已确认，扫描未发生）。
#[derive(Debug, Clone)]
pub struct QueryCtx {
    /// 原始查询文本（SQL 原文或 DSQP operation 序列化）。
    pub statement: String,
    /// 查询涉及的目标表（单表查询一个元素；JOIN 多个）。
    pub tables: Vec<String>,
    /// 查询主体（未认证路径为 None——嵌入式无 auth 场景）。
    pub principal_id: Option<String>,
}

/// ② 访问记录的访问结果（凡到即记，含认证失败/拒绝/限流）。
#[derive(Debug, Clone, Copy)]
pub enum AccessResult {
    /// 请求到达，尚未验证（认证之前记）。
    Attempt,
    /// 认证失败。
    AuthFailed,
    /// 限流拒绝。
    RateLimited,
    /// 权限拒绝。
    Denied,
    /// 认证 + 限流 + 权限均通过。
    Success,
}

impl AccessResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            AccessResult::Attempt => "attempt",
            AccessResult::AuthFailed => "auth_failed",
            AccessResult::RateLimited => "rate_limited",
            AccessResult::Denied => "denied",
            AccessResult::Success => "success",
        }
    }
}

/// ② 访问记录专用上下文（认证之前，尚无 WalOpType/table/key）。
///
/// 与 `HookCtx` 不同：访问记录发生在认证**之前**，此刻只有 HTTP 请求元数据
/// （method/path/agent_id/ip），没有操作类型、表名、key——那些要等解析后才产生。
/// 故 `on_access` 用独立上下文，不复用 `HookCtx`。
#[derive(Debug, Clone)]
pub struct AccessCtx {
    pub method: String,
    pub path: String,
    /// 从**未验签**的 Authorization 头提取的主体标识（仅追溯，不代表已认证）。
    pub agent_id: String,
    pub ip: Option<String>,
    /// 认证后才有（attempt/auth_failed/rate_limited 时为 None）。
    pub principal_id: Option<String>,
    /// 未验签的 Authorization 头原值（plan24 P0b：JwtAuthHook 的验签输入；
    /// 认证类钩子需要完整凭证而非提取后的主体标识。空串 = 无凭证。
    /// 接入方不填则 JWT 钩子收不到 token——与旧版行为兼容）。
    pub credential: String,
}

// ── 统一 trait ────────────────────────────────────────────────────────

/// 统一钩子 trait：覆盖写数据流 ③~节点 的全链路。
///
/// 每个方法对应架构图一个环节，**默认全 noop**——插件只 override 关心的方法，零侵入。
/// 详见模块文档的挂载点图。
pub trait PksHook: Send + Sync {
    /// 钩子名（调试/日志标识）。
    fn name(&self) -> &'static str {
        "anon"
    }

    // ── ② 访问记录（认证之前，凡到即记）────────────────────────────
    /// 访问记录：请求到达时触发（认证**之前**）。访问日志/合规追溯挂这。
    /// `result` 区分 attempt/auth_failed/rate_limited/denied/success——调用方在各阶段
    /// 重复触发，钩子记"谁在何时尝试访问什么、结果如何"。
    fn on_access(&self, _ctx: &AccessCtx, _result: AccessResult) {}

    // ── ③ 闸门（Leader，before 可短路）────────────────────────────
    /// 闸门前：权限/新鲜度/限流检查。返回 `ShortCircuit` = 拒绝，不进 WAL。
    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
        GateAction::Continue
    }

    /// 批量闸门：整批 `WalEntry` 一次过门（性能关键，O(批) 而非 O(N)）。
    ///
    /// 默认实现：循环调 `before_gate`（语义安全，性能 fallback）。
    /// 重写此方法以实现行级策略缓存 / 表级短路 / 整批决策。
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        for entry in entries {
            let ctx = HookCtx::request(entry.op_type, &entry.table, entry.key);
            if let GateAction::ShortCircuit(r) = self.before_gate(&ctx) {
                return GateAction::ShortCircuit(r);
            }
        }
        GateAction::Continue
    }

    /// 闸门后：闸门已通过、WAL 前。可记"放行了什么"。
    fn after_gate(&self, _ctx: &HookCtx) {}

    // ── ④ WAL（Leader，不可短路）──────────────────────────────────
    /// WAL 写前：最后一个"还没落盘"的观测点。
    fn before_wal(&self, _ctx: &HookCtx) {}

    /// WAL 写后：热区注册、审计取值（读 Old + 组 New）挂这。
    /// ★ 此时数据还没被 apply 覆盖——读旧值的时机天然正确。
    fn after_wal(&self, _ctx: &HookCtx) {}

    // ── ⑤ 攒批 + Raft flow（Leader）───────────────────────────────
    /// 攒批前：批量组装前的观测点（计时起点）。
    fn before_batch(&self, _ctx: &HookCtx) {}

    /// 攒批执行：WAL flush 后攒成批量，多节点在这发 Raft AppendEntries。
    /// 默认 noop（单节点/无复制场景）。**可失败**：返回 Err 上抛。
    fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {
        Ok(())
    }

    /// 攒批后：批量已发出、进节点前的观测点（计时终点）。
    fn after_batch(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}

    // ── 节点（Leader+Follower，不可短路）──────────────────────────
    /// 节点前：apply 前触发。观测/计时起点。
    fn before_node(&self, _ctx: &HookCtx) {}

    /// 节点后：apply 后触发。观测计时终点、缓存失效、ACL/分片变更。
    /// 按 `ctx.op_type` 区分子事件（CreateRole/ShardConfigChange/DDL/...）。
    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {}

    // ── 读路径（plan40 P0 新增；batch 粒度，零成本短路）─────────────
    /// 查询解析后、优化前：审计/限流/SQL 防火墙挂这。返回 `Deny` 短路。
    ///
    /// **零成本纪律**：未挂载插件时 registry 空查 O(1) 跳过（不进此回调）。
    fn on_query(&self, _ctx: &QueryCtx) -> QueryAction {
        QueryAction::Allow
    }

    /// 物理计划确定后、扫描前：RLS 读侧/列裁剪策略挂这。返回 `Deny` 短路。
    ///
    /// 插件在此可注入裁剪策略（通过 `principal`/`tables` 匹配预编译策略）。
    fn before_scan(&self, _ctx: &QueryCtx) -> QueryAction {
        QueryAction::Allow
    }

    /// 结果集组装完、返回前：脱敏/水印/结果集审计挂这。**可改写**（同步阻塞）。
    ///
    /// ⚠️ **同步阻塞语义**：装了插件意味着每个返回 batch 都要过插件，
    /// 插件慢路径 = 用户可见延迟。未安装 = registry 空查 O(1) 零回退。
    /// 插件实现禁持锁跨 batch（batch 粯度局部状态，`rows` 是单次批次切片）。
    fn on_result(
        &self,
        _ctx: &QueryCtx,
        _rows: &mut [std::collections::HashMap<String, serde_json::Value>],
    ) {
    }

    /// 本钩子的 `on_result` 是否改写结果集（plan51 P0-b 能力标记）。
    ///
    /// **默认 true（fail-closed）**：未显式声明只读的新钩子一律视为改写型——
    /// Arrow 列式直通（`select.rs try_arrow_passthrough`）对其退避到 JSON
    /// 物化路径，保证"忘声明 → 安全退避"而非"忘声明 → 改写被跳过"的
    /// fail-open 安全洞。只读观测型钩子（只记录不改行）显式 override 为
    /// `false` 后不再拖垮直通。
    fn mutates_result(&self) -> bool {
        true
    }

    // ── Raft 路由查询（非事件钩子，保留默认）──────────────────────
    /// 本节点是否 Leader（Raft 路由用，非事件钩子）。
    fn is_leader(&self) -> bool {
        true
    }
    /// Leader 地址（Raft 路由用，非事件钩子）。
    fn leader_addr(&self) -> Option<SocketAddr> {
        None
    }
}

// ── 统一注册中心 ──────────────────────────────────────────────────────

/// 统一钩子注册中心。替代平替期的 `HookManager` + 散落 `Box<dyn Fn>`。
///
/// 每个环节提供 `run_*` 方法，按注册顺序遍历执行。`run_before_gate` 遇
/// `ShortCircuit` 停止；`run_on_batch` 聚合 Result。
pub struct HookRegistry {
    hooks: std::sync::RwLock<Vec<Arc<dyn PksHook>>>,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self {
            hooks: std::sync::RwLock::new(Vec::new()),
        }
    }

    /// 注册一个钩子（追加到链尾，后注册的先生效……不对，按注册顺序执行）。
    pub fn register(&self, hook: Arc<dyn PksHook>) {
        // 锁中毒 = 前持锁线程 panic；恢复数据继续（Vec push 无半完成态）
        pks_common::lock_util::write_or_recover(&self.hooks).push(hook);
    }

    /// Builder 风格：链式注册。
    pub fn with(self, hook: Arc<dyn PksHook>) -> Self {
        self.register(hook);
        self
    }

    /// 当前已注册的钩子数（调试/测试用）。
    pub fn len(&self) -> usize {
        pks_common::lock_util::read_or_recover(&self.hooks).len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        pks_common::lock_util::read_or_recover(&self.hooks).is_empty()
    }

    /// 按注册顺序列出已注册钩子名（plan26 3.8：dashboard 挂载只读视图）。
    ///
    /// 只回名不回 trait 对象——挂载点是编译期语义（trait 方法默认 noop，
    /// 运行时无法探测哪些被 override），前端展示按 name 对静态表。
    pub fn names(&self) -> Vec<&'static str> {
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .map(|h| h.name())
            .collect()
    }

    // ── ② 访问记录 ──

    /// 执行 `on_access`（认证之前，凡到即记）。访问日志/合规追溯钩子挂这。
    pub fn run_on_access(&self, ctx: &AccessCtx, result: AccessResult) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.on_access(ctx, result);
        }
    }

    // ── ③ 闸门 ──

    /// 按顺序执行 `before_gate`，遇 `ShortCircuit` 停止并返回其结果。
    /// 全部 Continue → 返回 None（放行）。
    pub fn run_before_gate(&self, ctx: &HookCtx) -> Option<PksResult<()>> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            if let GateAction::ShortCircuit(r) = hook.before_gate(ctx) {
                return Some(r);
            }
        }
        None
    }

    /// 批量闸门：一次过整批 `WalEntry`，**不是循环单条**。
    ///
    /// 真正零成本：让钩子 override `before_gate_many` —— 内部按 (table, op) 聚合，
    /// 复用编译后策略，O(批) 判定而非 O(N) hook 调用。
    /// 未 override 的钩子走 trait 默认实现（循环 `before_gate`）。
    ///
    /// 单条 DML 路径不要用这个，调 `run_before_gate` 避免切片分配。
    pub fn run_before_gate_many(&self, entries: &[WalEntry]) -> Option<PksResult<()>> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            if let GateAction::ShortCircuit(r) = hook.before_gate_many(entries) {
                return Some(r);
            }
        }
        None
    }

    /// 全部执行 `after_gate`。
    pub fn run_after_gate(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.after_gate(ctx);
        }
    }

    // ── ④ WAL ──

    /// 全部执行 `before_wal`。
    pub fn run_before_wal(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.before_wal(ctx);
        }
    }

    /// 全部执行 `after_wal`（热区注册、审计取值等，不可失败）。
    pub fn run_after_wal(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.after_wal(ctx);
        }
    }

    // ── ⑤ 攒批 ──

    /// 全部执行 `before_batch`（计时起点）。
    pub fn run_before_batch(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.before_batch(ctx);
        }
    }

    /// 执行 `on_batch`（Raft flow）。任一失败即返回 Err（上抛）。
    pub fn run_on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.on_batch(entries, ack)?;
        }
        Ok(())
    }

    /// 全部执行 `after_batch`（计时终点）。
    pub fn run_after_batch(&self, ctx: &HookCtx, result: &PksResult<()>) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.after_batch(ctx, result);
        }
    }

    // ── 节点 ──

    /// 全部执行 `before_node`（观测/计时起点）。
    pub fn run_before_node(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.before_node(ctx);
        }
    }

    /// 全部执行 `after_node`（观测终点、缓存失效、ACL/分片变更）。
    pub fn run_after_node(&self, ctx: &HookCtx, result: &PksResult<()>) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.after_node(ctx, result);
        }
    }

    // ── Raft 路由查询（委托首个非默认实现）──

    /// 是否 Leader（任一钩子说是 Leader 即是）。
    pub fn is_leader(&self) -> bool {
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .any(|h| h.is_leader())
    }

    /// Leader 地址（取首个提供地址的钩子）。
    pub fn leader_addr(&self) -> Option<SocketAddr> {
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .find_map(|h| h.leader_addr())
    }

    // ── 读路径（plan40 P0）──

    /// 执行 `on_query`（解析后/优化前）。遇 `Deny` 停止并返回其结果。
    /// **零成本短路**：hooks 空时 O(1) 空查直接放行（不进循环）。
    pub fn run_on_query(&self, ctx: &QueryCtx) -> Option<PksResult<()>> {
        if self.is_empty() {
            return None;
        }
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            if let QueryAction::Deny(r) = hook.on_query(ctx) {
                return Some(r);
            }
        }
        None
    }

    /// 执行 `before_scan`（计划确定后/扫描前）。遇 `Deny` 停止并返回其结果。
    /// **零成本短路**：同 `run_on_query`。
    pub fn run_before_scan(&self, ctx: &QueryCtx) -> Option<PksResult<()>> {
        if self.is_empty() {
            return None;
        }
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            if let QueryAction::Deny(r) = hook.before_scan(ctx) {
                return Some(r);
            }
        }
        None
    }

    /// 执行 `on_result`（结果组装完/返回前，可改写）。
    /// **零成本短路**：hooks 空时 O(1) 跳过（batch 零接触，逐字节不变）。
    pub fn run_on_result(
        &self,
        ctx: &QueryCtx,
        rows: &mut [std::collections::HashMap<String, serde_json::Value>],
    ) {
        if self.is_empty() {
            return;
        }
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            hook.on_result(ctx, rows);
        }
    }

    /// 是否存在任一改写型 on_result 钩子（plan51 P0-b；registry 空时 false）。
    /// 供 Arrow 列式直通守卫做 fail-closed 判定：任一钩子未显式声明
    /// `mutates_result() == false` 即视为改写型 → 直通退避（见 trait 方法文档）。
    pub fn any_result_mutator(&self) -> bool {
        if self.is_empty() {
            return false;
        }
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .any(|h| h.mutates_result())
    }
}

impl Default for HookRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 记录调用顺序的测试钩子。
    struct TraceHook {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl PksHook for TraceHook {
        fn name(&self) -> &'static str {
            self.name
        }
        fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
            self.log
                .lock()
                .unwrap()
                .push(format!("{}:before_gate", self.name));
            GateAction::Continue
        }
        fn after_wal(&self, _ctx: &HookCtx) {
            self.log
                .lock()
                .unwrap()
                .push(format!("{}:after_wal", self.name));
        }
        fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {
            self.log
                .lock()
                .unwrap()
                .push(format!("{}:on_batch", self.name));
            Ok(())
        }
        fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {
            self.log
                .lock()
                .unwrap()
                .push(format!("{}:after_node", self.name));
        }
    }

    struct DenyHook;
    impl PksHook for DenyHook {
        fn name(&self) -> &'static str {
            "deny"
        }
        fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
            GateAction::ShortCircuit(Err(pks_common::error::PksError::PermissionDenied(
                "denied".into(),
            )))
        }
    }

    fn ctx() -> HookCtx {
        HookCtx::request(WalOpType::Insert, "t", 1)
    }

    #[test]
    fn registry_executes_in_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let reg = HookRegistry::new()
            .with(Arc::new(TraceHook {
                name: "a",
                log: log.clone(),
            }))
            .with(Arc::new(TraceHook {
                name: "b",
                log: log.clone(),
            }));
        let c = ctx();
        reg.run_before_gate(&c);
        reg.run_after_wal(&c);
        let _ = reg.run_on_batch(&[], AckLevel::LeaderOnly);
        reg.run_after_node(&c, &Ok(()));
        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[
                "a:before_gate",
                "b:before_gate",
                "a:after_wal",
                "b:after_wal",
                "a:on_batch",
                "b:on_batch",
                "a:after_node",
                "b:after_node",
            ]
        );
    }

    #[test]
    fn short_circuit_stops_before_gate() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let reg = HookRegistry::new()
            .with(Arc::new(TraceHook {
                name: "a",
                log: log.clone(),
            }))
            .with(Arc::new(DenyHook))
            .with(Arc::new(TraceHook {
                name: "b",
                log: log.clone(),
            }));
        let r = reg.run_before_gate(&ctx());
        assert!(matches!(r, Some(Err(_))), "应短路返回拒绝");
        // a 执行了，b 没机会执行
        assert_eq!(log.lock().unwrap().as_slice(), &["a:before_gate"]);
    }

    #[test]
    fn empty_registry_passes_gate() {
        let reg = HookRegistry::new();
        assert!(reg.run_before_gate(&ctx()).is_none(), "空 registry 应放行");
        assert!(reg.is_empty());
    }

    // ── 读路径三钩子（plan40 P0）──

    /// on_query 拒绝的测试钩子。
    struct QueryDenyHook;
    impl PksHook for QueryDenyHook {
        fn name(&self) -> &'static str {
            "query_deny"
        }
        fn on_query(&self, _ctx: &QueryCtx) -> QueryAction {
            QueryAction::Deny(Err(pks_common::error::PksError::PermissionDenied(
                "query denied".into(),
            )))
        }
    }

    /// before_scan 拒绝的测试钩子。
    struct ScanDenyHook;
    impl PksHook for ScanDenyHook {
        fn name(&self) -> &'static str {
            "scan_deny"
        }
        fn before_scan(&self, _ctx: &QueryCtx) -> QueryAction {
            QueryAction::Deny(Err(pks_common::error::PksError::PermissionDenied(
                "scan denied".into(),
            )))
        }
    }

    /// on_result 改写行的测试钩子（脱敏语义：删除敏感列）。
    struct MaskHook;
    impl PksHook for MaskHook {
        fn name(&self) -> &'static str {
            "mask"
        }
        fn on_result(
            &self,
            _ctx: &QueryCtx,
            rows: &mut [std::collections::HashMap<String, serde_json::Value>],
        ) {
            for row in rows.iter_mut() {
                row.remove("secret");
            }
        }
    }

    fn qctx() -> QueryCtx {
        QueryCtx {
            statement: "SELECT * FROM t".into(),
            tables: vec!["t".into()],
            principal_id: None,
        }
    }

    #[test]
    fn empty_registry_read_path_zero_cost() {
        // 空 registry：三个读路径方法都应 O(1) 放行（None / 不改行）
        let reg = HookRegistry::new();
        assert!(reg.run_on_query(&qctx()).is_none());
        assert!(reg.run_before_scan(&qctx()).is_none());
        let mut rows = vec![std::collections::HashMap::from([(
            "secret".to_string(),
            serde_json::json!("v"),
        )])];
        reg.run_on_result(&qctx(), &mut rows);
        assert_eq!(rows[0].len(), 1, "空 registry 不应改写结果集");
    }

    #[test]
    fn on_query_deny_short_circuits() {
        let reg = HookRegistry::new().with(Arc::new(QueryDenyHook));
        let r = reg.run_on_query(&qctx());
        assert!(matches!(r, Some(Err(_))), "on_query 应短路返回拒绝");
    }

    #[test]
    fn before_scan_deny_short_circuits() {
        let reg = HookRegistry::new().with(Arc::new(ScanDenyHook));
        let r = reg.run_before_scan(&qctx());
        assert!(matches!(r, Some(Err(_))), "before_scan 应短路返回拒绝");
    }

    #[test]
    fn on_result_rewrites_rows() {
        let reg = HookRegistry::new().with(Arc::new(MaskHook));
        let mut rows = vec![
            std::collections::HashMap::from([
                ("id".to_string(), serde_json::json!(1)),
                ("secret".to_string(), serde_json::json!("s1")),
            ]),
            std::collections::HashMap::from([
                ("id".to_string(), serde_json::json!(2)),
                ("secret".to_string(), serde_json::json!("s2")),
            ]),
        ];
        reg.run_on_result(&qctx(), &mut rows);
        assert!(rows.iter().all(|r| !r.contains_key("secret")));
        assert!(rows.iter().all(|r| r.contains_key("id")));
    }

    // ── 批量闸门 before_gate_many ──

    /// 只拒表 "deny_table" 的钩子。
    struct TableDenyHook;
    impl PksHook for TableDenyHook {
        fn name(&self) -> &'static str {
            "table_deny"
        }
        fn before_gate(&self, ctx: &HookCtx) -> GateAction {
            if ctx.table == "deny_table" {
                GateAction::ShortCircuit(Err(pks_common::error::PksError::PermissionDenied(
                    "table denied".into(),
                )))
            } else {
                GateAction::Continue
            }
        }
    }

    fn entry(table: &str) -> WalEntry {
        WalEntry::new(
            pks_common::wal::WalLsn(1),
            pks_common::wal::TxnId(0),
            pks_common::wal::WalLsn(0),
            WalOpType::Insert,
            table.to_string(),
            1,
            Vec::new(),
        )
    }

    #[test]
    fn before_gate_many_default_loops_single_gate() {
        // 未 override before_gate_many 时走默认实现=循环单条判定
        let reg = HookRegistry::new().with(Arc::new(TableDenyHook));

        // 全放行批次
        let batch_ok = vec![entry("t1"), entry("t2")];
        assert!(reg.run_before_gate_many(&batch_ok).is_none());

        // 含拒收表批次
        let batch_deny = vec![entry("t1"), entry("deny_table")];
        assert!(
            matches!(reg.run_before_gate_many(&batch_deny), Some(Err(_))),
            "批内任一拒收表应整批短路"
        );
    }

    #[test]
    fn on_batch_error_aggregates() {
        struct FailBatchHook;
        impl PksHook for FailBatchHook {
            fn name(&self) -> &'static str {
                "fail_batch"
            }
            fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {
                Err(pks_common::error::PksError::Internal("raft failed".into()))
            }
        }
        let reg = HookRegistry::new().with(Arc::new(FailBatchHook));
        assert!(
            reg.run_on_batch(&[], AckLevel::LeaderOnly).is_err(),
            "on_batch 失败应上抛"
        );
    }

    // ── Registry 元数据 ──

    #[test]
    fn registry_len_names_builder_chain() {
        let reg = HookRegistry::new()
            .with(Arc::new(TraceHook {
                name: "a",
                log: Arc::new(Mutex::new(Vec::new())),
            }))
            .with(Arc::new(DenyHook));
        assert_eq!(reg.len(), 2);
        assert!(!reg.is_empty());
        assert_eq!(reg.names(), vec!["a", "deny"]);
    }

    #[test]
    fn registry_default_is_new() {
        let reg = HookRegistry::default();
        assert!(reg.is_empty());
        assert_eq!(reg.len(), 0);
    }

    // ── 枚举/上下文单元 ──

    #[test]
    fn access_result_as_str_all_variants() {
        assert_eq!(AccessResult::Attempt.as_str(), "attempt");
        assert_eq!(AccessResult::AuthFailed.as_str(), "auth_failed");
        assert_eq!(AccessResult::RateLimited.as_str(), "rate_limited");
        assert_eq!(AccessResult::Denied.as_str(), "denied");
        assert_eq!(AccessResult::Success.as_str(), "success");
    }

    #[test]
    fn hook_ctx_request_fills_defaults() {
        let c = HookCtx::request(WalOpType::Insert, "orders", 42);
        assert_eq!(c.op_type, WalOpType::Insert);
        assert_eq!(c.table, "orders");
        assert_eq!(c.key, 42);
        assert!(c.values.is_none());
        assert!(c.lsn.is_none(), "请求层上下文无 LSN");
        assert!(c.is_leader.is_none());
        assert!(c.leader_addr.is_none());
    }

    #[test]
    fn hook_ctx_from_entry_carries_lsn() {
        let e = entry("orders");
        let c = HookCtx::from_entry(&e);
        assert_eq!(c.op_type, WalOpType::Insert);
        assert_eq!(c.table, "orders");
        assert_eq!(c.key, e.key);
        assert_eq!(c.lsn, Some(e.lsn.0), "状态机层上下文应携带 LSN");
    }

    #[test]
    fn raft_route_delegates_to_hooks() {
        // is_leader: 任一钩子说 Leader 即是；leader_addr: 取首个提供地址的
        struct FollowerHook;
        impl PksHook for FollowerHook {
            fn name(&self) -> &'static str {
                "follower"
            }
            fn is_leader(&self) -> bool {
                false
            }
        }
        let addr: SocketAddr = "10.0.0.1:7000".parse().unwrap();
        struct RouterHook {
            addr: SocketAddr,
        }
        impl PksHook for RouterHook {
            fn name(&self) -> &'static str {
                "router"
            }
            fn is_leader(&self) -> bool {
                true
            }
            fn leader_addr(&self) -> Option<SocketAddr> {
                Some(self.addr)
            }
        }

        let reg = HookRegistry::new()
            .with(Arc::new(FollowerHook))
            .with(Arc::new(RouterHook { addr }));
        assert!(reg.is_leader(), "任一钩子说 Leader 即是 Leader");
        assert_eq!(reg.leader_addr(), Some(addr));

        // 全空钩子：trait 默认 is_leader()=true、leader_addr()=None
        let reg2 = HookRegistry::new().with(Arc::new(FollowerHook));
        assert!(!reg2.is_leader());
        assert_eq!(reg2.leader_addr(), None);
    }
}

#[cfg(test)]
mod hook_contract_tests {
    use super::*;

    struct NoopProbe;
    impl PksHook for NoopProbe {}

    #[test]
    fn default_hook_is_noop() {
        // 全默认实现的钩子：所有挂载点可安全调用（noop 契约）
        let h = NoopProbe;
        assert_eq!(h.name(), "anon", "默认名 anon");
    }

    #[test]
    fn registry_register_and_len() {
        use std::sync::Arc;
        let r = HookRegistry::new();
        assert_eq!(r.len(), 0, "空注册表");
        r.register(Arc::new(NoopProbe));
        assert_eq!(r.len(), 1, "注册后 1");
    }
}
