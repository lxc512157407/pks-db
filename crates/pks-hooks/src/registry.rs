use crate::*;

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

