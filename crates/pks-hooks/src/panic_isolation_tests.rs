//! P1-H2（codeview 2026-09-27）：钩子 panic 隔离契约测试。
//!
//! 本文件的 `panic!` 是**被测行为本身**（模拟失控插件），不是生产代码路径。
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//!
//! 钩子是插件代码（第三方/用户实现），panic 不得击穿调用栈——写路径钩子
//! 跑在 Raft apply 线程上，panic 会击穿 Raft 循环（共识安全）。
//!
//! 契约：
//! - **可短路点**（before_gate / before_gate_many / on_batch / on_query /
//!   before_scan / is_leader / mutates_result）→ panic 按 **fail-closed**
//!   兜底（拒绝 / false / 保守 true），绝不能退化成"没人拦 = 放行"；
//! - **观测点**（on_access / after_wal / on_result / before_node …）→
//!   panic 只跳过该钩子，链上其余钩子继续执行，不影响请求成败。
//! - 全链路：`hook_panic_count()` 递增，保证隔离不是"静默吞掉"。

use super::*;
use std::sync::Mutex;

/// 记录"哪些钩子真的被调用过"的观测钩子（永不 panic）。
struct TraceHook {
    name: &'static str,
    log: Arc<Mutex<Vec<String>>>,
}

impl PksHook for TraceHook {
    fn name(&self) -> &'static str {
        self.name
    }
    fn on_access(&self, _ctx: &AccessCtx, _result: AccessResult) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:on_access", self.name));
    }
    fn after_wal(&self, _ctx: &HookCtx) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:after_wal", self.name));
    }
    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:after_node", self.name));
    }
    fn on_result(
        &self,
        _ctx: &QueryCtx,
        rows: &mut [std::collections::HashMap<String, serde_json::Value>],
    ) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:on_result", self.name));
        for row in rows.iter_mut() {
            row.insert("seen".into(), serde_json::Value::Bool(true));
        }
    }
}

/// 在所有挂载点都 panic 的钩子（模拟失控插件）。
struct PanicHook;

impl PksHook for PanicHook {
    fn name(&self) -> &'static str {
        "panic"
    }
    fn on_access(&self, _ctx: &AccessCtx, _result: AccessResult) {
        panic!("on_access boom");
    }
    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
        panic!("before_gate boom");
    }
    fn before_gate_many(&self, _entries: &[WalEntry]) -> GateAction {
        panic!("before_gate_many boom");
    }
    fn after_wal(&self, _ctx: &HookCtx) {
        panic!("after_wal boom");
    }
    fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {
        panic!("on_batch boom");
    }
    fn before_node(&self, _ctx: &HookCtx) {
        panic!("before_node boom");
    }
    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {
        panic!("after_node boom");
    }
    fn is_leader(&self) -> bool {
        panic!("is_leader boom");
    }
    fn leader_addr(&self) -> Option<SocketAddr> {
        panic!("leader_addr boom");
    }
    fn mutates_result(&self) -> bool {
        panic!("mutates_result boom");
    }
    fn on_query(&self, _ctx: &QueryCtx) -> QueryAction {
        panic!("on_query boom");
    }
    fn before_scan(&self, _ctx: &QueryCtx) -> QueryAction {
        panic!("before_scan boom");
    }
    fn on_result(
        &self,
        _ctx: &QueryCtx,
        _rows: &mut [std::collections::HashMap<String, serde_json::Value>],
    ) {
        panic!("on_result boom");
    }
}

fn hook_ctx() -> HookCtx {
    HookCtx::request(WalOpType::Insert, "t", 1)
}

fn query_ctx() -> QueryCtx {
    QueryCtx {
        statement: "SELECT * FROM t".into(),
        tables: vec!["t".into()],
        principal_id: None,
        column_source_map: None,
    }
}

fn access_ctx() -> AccessCtx {
    AccessCtx {
        method: "POST".into(),
        path: "/mcp".into(),
        agent_id: "tester".into(),
        ip: None,
        principal_id: None,
        credential: String::new(),
    }
}

fn wal_entries() -> Vec<WalEntry> {
    Vec::new()
}

/// 可短路点：before_gate panic → 拒绝（fail-closed），不得放行。
#[test]
fn before_gate_panic_denies() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    let before = hook_panic_count();
    let r = reg.run_before_gate(&hook_ctx());
    let denied = r.expect("闸门 panic 必须短路（P1-H2）");
    assert!(denied.is_err(), "panic 必须 fail-closed，不得放行");
    let msg = format!("{}", denied.unwrap_err());
    assert!(msg.contains("fail-closed"), "错误信息需标明兜底语义：{msg}");
    assert!(hook_panic_count() > before, "panic 计数应递增（留痕）");
}

/// 可短路点：before_gate_many panic → 拒绝。
#[test]
fn before_gate_many_panic_denies() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    let r = reg.run_before_gate_many(&wal_entries());
    assert!(r.expect("批量闸门 panic 必须短路").is_err());
}

/// 可短路点：on_batch panic → Err（不得让本批进 Raft）。
#[test]
fn on_batch_panic_returns_err() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    let r = reg.run_on_batch(&wal_entries(), AckLevel::Majority);
    assert!(r.is_err(), "on_batch panic 必须阻止本批复制（P1-H2）");
}

/// 可短路点：读拦截 panic → Deny（不得退化成放行）。
#[test]
fn read_intercept_panic_denies() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    let q = query_ctx();
    assert!(
        reg.run_on_query(&q)
            .expect("on_query panic 必须 Deny")
            .is_err()
    );
    assert!(
        reg.run_before_scan(&q)
            .expect("before_scan panic 必须 Deny")
            .is_err()
    );
}

/// 路由查询：is_leader panic → false（不能因恐慌把自己当 Leader）。
#[test]
fn is_leader_panic_is_false() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    assert!(!reg.is_leader(), "panic 的钩子不得贡献 Leader 判定");
    assert!(
        reg.leader_addr().is_none(),
        "panic 的钩子不得贡献 Leader 地址"
    );
}

/// any_result_mutator：panic → true（保守退避 Arrow 直通）。
#[test]
fn mutates_result_panic_is_true() {
    let reg = HookRegistry::new().with(Arc::new(PanicHook));
    assert!(
        reg.any_result_mutator(),
        "能力未知时必须保守判定为改写型（fail-closed）"
    );
}

/// 观测点：panic 只跳过该钩子——链上其余钩子照常执行，调用不失败。
#[test]
fn observation_points_skip_panicked_hook_and_continue() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let reg = HookRegistry::new()
        .with(Arc::new(PanicHook))
        .with(Arc::new(TraceHook {
            name: "trace",
            log: log.clone(),
        }));

    reg.run_on_access(&access_ctx(), AccessResult::Success);
    reg.run_after_wal(&hook_ctx());
    reg.run_before_node(&hook_ctx());
    reg.run_after_node(&hook_ctx(), &Ok(()));

    let mut rows = vec![std::collections::HashMap::new()];
    reg.run_on_result(&query_ctx(), &mut rows);

    let seen = log.lock().unwrap().clone();
    assert!(
        seen.contains(&"trace:on_access".to_string()),
        "panic 钩子之后的钩子必须继续执行：{seen:?}"
    );
    assert!(seen.contains(&"trace:after_wal".to_string()), "{seen:?}");
    assert!(seen.contains(&"trace:after_node".to_string()), "{seen:?}");
    assert!(seen.contains(&"trace:on_result".to_string()), "{seen:?}");
    assert_eq!(
        rows[0].get("seen"),
        Some(&serde_json::Value::Bool(true)),
        "存活钩子对 rows 的改写必须生效"
    );
}

/// 隔离不改变正常语义：无 panic 时放行/拒绝行为与修复前一致。
#[test]
fn non_panicking_hooks_keep_semantics() {
    let reg = HookRegistry::new();
    assert!(reg.run_before_gate(&hook_ctx()).is_none(), "空链放行");
    assert!(!reg.is_leader(), "空链非 Leader");
    assert!(!reg.any_result_mutator(), "空链无改写型");
    assert!(reg.run_on_batch(&wal_entries(), AckLevel::Majority).is_ok());
    let before = hook_panic_count();
    reg.run_on_access(&access_ctx(), AccessResult::Success);
    assert_eq!(hook_panic_count(), before, "无 panic 时计数不变");
}
