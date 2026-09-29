use crate::*;
use pks_common::error::PksError;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};

/// 钩子 panic 累计次数（进程级，`isolate_hook` 每次隔离 +1）。
static HOOK_PANIC_COUNT: AtomicU64 = AtomicU64::new(0);

/// 钩子 panic 累计次数（P1-H2 可观测性）。
///
/// 观测点的 panic 被静默隔离——没有这个计数器，"某个钩子一直在 panic"
/// 在日志之外不留任何痕迹。运维告警与测试断言用它判定隔离是否生效。
pub fn hook_panic_count() -> u64 {
    HOOK_PANIC_COUNT.load(Ordering::Relaxed)
}

/// panic 隔离执行（P1-H2）。
///
/// 钩子是插件代码（含第三方/用户自定义实现），panic **不得击穿调用栈**：
/// - 写路径钩子跑在 Raft apply 线程上，panic 会击穿 Raft 循环（共识安全，
///   这是 P1-H2 的原始风险描述）；
/// - 观测点（on_access / after_wal / on_result …）panic 更不该让一次
///   已经完成的写入失败。
///
/// 返回 `None` = 该钩子 panic，调用方按挂载点语义兜底：
/// **可短路点**（闸门 / 读拦截 / on_batch）→ fail-closed 拒绝；
/// **观测点** → 跳过该钩子、继续执行链上其余钩子。
///
/// 依赖 `panic = "unwind"`（当前 profile 默认）。`panic = "abort"` 下
/// `catch_unwind` 无效、panic 仍会终止进程——部署 abort 模式前须知晓。
fn isolate_hook<R>(point: &'static str, hook: &'static str, f: impl FnOnce() -> R) -> Option<R> {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(_) => {
            HOOK_PANIC_COUNT.fetch_add(1, Ordering::Relaxed);
            // 不 downcast panic payload：payload 是任意 Box<dyn Any>，
            // 格式化/解引用本身有二次 panic 风险（隔离器自己 panic 就
            // 失去了意义）。定位信息靠 hook + point 已足够。
            tracing::error!(
                hook,
                point,
                "hook panicked; isolated by HookRegistry (P1-H2)"
            );
            None
        }
    }
}

/// panic 兜底错误：可短路挂载点把 panic 翻译成"拒绝"（fail-closed）。
fn hook_panicked(point: &'static str, hook: &'static str) -> PksError {
    PksError::PluginError(format!(
        "hook '{hook}' panicked at mount point '{point}'; request denied (fail-closed)"
    ))
}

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
    ///
    /// 观测点：钩子 panic 只跳过该钩子（P1-H2），不得影响请求成败。
    pub fn run_on_access(&self, ctx: &AccessCtx, result: AccessResult) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("on_access", name, || hook.on_access(ctx, result));
        }
    }

    // ── ③ 闸门 ──

    /// 按顺序执行 `before_gate`，遇 `ShortCircuit` 停止并返回其结果。
    /// 全部 Continue → 返回 None（放行）。
    ///
    /// P1-H2：钩子 panic 按 **fail-closed** 处理——闸门钩子 panic 等同拒绝
    /// （panic 不能变成"没人拦 = 放行"）。
    pub fn run_before_gate(&self, ctx: &HookCtx) -> Option<PksResult<()>> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            match isolate_hook("before_gate", name, || hook.before_gate(ctx)) {
                Some(GateAction::ShortCircuit(r)) => return Some(r),
                Some(GateAction::Continue) => {}
                None => return Some(Err(hook_panicked("before_gate", name))),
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
    ///
    /// P1-H2：同 `run_before_gate`——panic 等同拒绝（fail-closed）。
    pub fn run_before_gate_many(&self, entries: &[WalEntry]) -> Option<PksResult<()>> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            match isolate_hook("before_gate_many", name, || hook.before_gate_many(entries)) {
                Some(GateAction::ShortCircuit(r)) => return Some(r),
                Some(GateAction::Continue) => {}
                None => return Some(Err(hook_panicked("before_gate_many", name))),
            }
        }
        None
    }

    /// 全部执行 `after_gate`（观测点：panic 只跳过该钩子，P1-H2）。
    pub fn run_after_gate(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("after_gate", name, || hook.after_gate(ctx));
        }
    }

    // ── ④ WAL ──

    /// 全部执行 `before_wal`（观测点：panic 只跳过该钩子，P1-H2）。
    pub fn run_before_wal(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("before_wal", name, || hook.before_wal(ctx));
        }
    }

    /// 全部执行 `after_wal`（热区注册、审计取值等，不可失败）。
    ///
    /// 观测点：panic 只跳过该钩子（P1-H2）——不可失败的挂载点不能因为
    /// 一个插件 panic 就让整批写入回滚。
    pub fn run_after_wal(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("after_wal", name, || hook.after_wal(ctx));
        }
    }

    // ── ⑤ 攒批 ──

    /// 全部执行 `before_batch`（计时起点，观测点：panic 只跳过，P1-H2）。
    pub fn run_before_batch(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("before_batch", name, || hook.before_batch(ctx));
        }
    }

    /// 执行 `on_batch`（Raft flow）。任一失败即返回 Err（上抛）。
    ///
    /// P1-H2：钩子 panic 同 Err（fail-closed）——on_batch 是复制前的最后
    /// 一道闸门，panic 必须阻止本批进入 Raft。
    pub fn run_on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            match isolate_hook("on_batch", name, || hook.on_batch(entries, ack)) {
                Some(Ok(())) => {}
                Some(Err(e)) => return Err(e),
                None => return Err(hook_panicked("on_batch", name)),
            }
        }
        Ok(())
    }

    /// 全部执行 `after_batch`（计时终点，观测点：panic 只跳过，P1-H2）。
    pub fn run_after_batch(&self, ctx: &HookCtx, result: &PksResult<()>) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("after_batch", name, || hook.after_batch(ctx, result));
        }
    }

    // ── 节点 ──

    /// 全部执行 `before_node`（观测/计时起点，panic 只跳过，P1-H2）。
    pub fn run_before_node(&self, ctx: &HookCtx) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("before_node", name, || hook.before_node(ctx));
        }
    }

    /// 全部执行 `after_node`（观测终点、缓存失效、ACL/分片变更；
    /// panic 只跳过该钩子，P1-H2）。
    pub fn run_after_node(&self, ctx: &HookCtx, result: &PksResult<()>) {
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let _ = isolate_hook("after_node", name, || hook.after_node(ctx, result));
        }
    }

    // ── Raft 路由查询（委托首个非默认实现）──

    /// 是否 Leader（任一钩子说是 Leader 即是）。
    ///
    /// P1-H2：panic 的钩子按 **false** 计（fail-closed）——"没人说是 Leader"
    /// 绝不能因为插件 panic 变成"默认我是 Leader"。
    pub fn is_leader(&self) -> bool {
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .any(|h| {
                let name = h.name();
                isolate_hook("is_leader", name, || h.is_leader()).unwrap_or(false)
            })
    }

    /// Leader 地址（取首个提供地址的钩子）。
    ///
    /// P1-H2：panic 的钩子视为"未提供地址"，继续问下一个。
    pub fn leader_addr(&self) -> Option<SocketAddr> {
        pks_common::lock_util::read_or_recover(&self.hooks)
            .iter()
            .find_map(|h| {
                let name = h.name();
                isolate_hook("leader_addr", name, || h.leader_addr()).flatten()
            })
    }

    // ── 读路径（plan40 P0）──

    /// 执行 `on_query`（解析后/优化前）。遇 `Deny` 停止并返回其结果。
    /// **零成本短路**：hooks 空时 O(1) 空查直接放行（不进循环）。
    ///
    /// P1-H2：钩子 panic 按 **Deny** 处理（fail-closed）——读拦截钩子
    /// panic 必须挡住查询，而不是退化成"没钩子 = 放行"。
    pub fn run_on_query(&self, ctx: &QueryCtx) -> Option<PksResult<()>> {
        if self.is_empty() {
            return None;
        }
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            match isolate_hook("on_query", name, || hook.on_query(ctx)) {
                Some(QueryAction::Deny(r)) => return Some(r),
                Some(QueryAction::Allow) => {}
                None => return Some(Err(hook_panicked("on_query", name))),
            }
        }
        None
    }

    /// 执行 `before_scan`（计划确定后/扫描前）。遇 `Deny` 停止并返回其结果。
    /// **零成本短路**：同 `run_on_query`。
    ///
    /// P1-H2：同 `run_on_query`——panic = Deny（fail-closed）。
    pub fn run_before_scan(&self, ctx: &QueryCtx) -> Option<PksResult<()>> {
        if self.is_empty() {
            return None;
        }
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            match isolate_hook("before_scan", name, || hook.before_scan(ctx)) {
                Some(QueryAction::Deny(r)) => return Some(r),
                Some(QueryAction::Allow) => {}
                None => return Some(Err(hook_panicked("before_scan", name))),
            }
        }
        None
    }

    /// 执行 `on_result`（结果组装完/返回前，可改写）。
    /// **零成本短路**：hooks 空时 O(1) 跳过（batch 零接触，逐字节不变）。
    ///
    /// P1-H2 语义细化（codeview 2026-09-29）：on_result 上挂的并非纯观测——
    /// MaskingHook/ColumnSecurityHook 是**安全改写型**（脱敏/删列）。改写型
    /// 钩子 panic = 出口过滤不可信，**fail-closed 拒绝响应**（绝不把可能
    /// 未脱敏的原始数据返回客户端）；能力未知（`mutates_result` 也 panic）
    /// 按改写型保守处理。声明 `mutates_result()==false` 的观测型 panic 仍只
    /// 跳过该钩子。链不中断：后续钩子（含审计类）照常执行，由调用方统一
    /// 放弃响应——审计/观测钩子的留痕不因前序 panic 丢失。
    ///
    /// 返回 `Err(PermissionDenied)`：rows 内容不可信，调用方**必须**放弃本
    /// 响应（不得把 rows 返回客户端）。
    pub fn run_on_result(
        &self,
        ctx: &QueryCtx,
        rows: &mut [std::collections::HashMap<String, serde_json::Value>],
    ) -> Result<(), pks_common::error::PksError> {
        if self.is_empty() {
            return Ok(());
        }
        let mut unsafe_rows: Option<&'static str> = None;
        for hook in pks_common::lock_util::read_or_recover(&self.hooks).iter() {
            let name = hook.name();
            let mutates =
                isolate_hook("mutates_result", name, || hook.mutates_result()).unwrap_or(true);
            if isolate_hook("on_result", name, || hook.on_result(ctx, &mut *rows)).is_none()
                && mutates
                && unsafe_rows.is_none()
            {
                unsafe_rows = Some(name);
            }
        }
        if let Some(name) = unsafe_rows {
            return Err(pks_common::error::PksError::PermissionDenied(format!(
                "response rejected (fail-closed): result-mutating hook `{name}` panicked; masking could not be confirmed"
            )));
        }
        Ok(())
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
            .any(|h| {
                let name = h.name();
                // P1-H2：panic 按"改写型"计（fail-closed）——无法判定能力
                // 时保守退避 Arrow 直通，而不是冒险跳过改写。
                isolate_hook("mutates_result", name, || h.mutates_result()).unwrap_or(true)
            })
    }
}

impl Default for HookRegistry {
    fn default() -> Self {
        Self::new()
    }
}
