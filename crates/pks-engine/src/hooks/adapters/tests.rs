use super::*;
use crate::auth::Principal;
use crate::distributed::types::AckLevel;
use crate::error::PksError;
use crate::hooks::HookRegistry;
use crate::hooks::{HookCtx, PksHook};
use crate::storage::wal::WalEntry;
use crate::storage::wal::WalOpType;
use std::collections::HashMap;
use std::sync::Arc;

#[test]
fn authz_hook_allows_super_admin_through_deny_all() {
    // DenyAllAuthorizer 是 fail-closed 占位：非超管一律拒绝，但超管总可通过
    //（防止锁死后无人能操作）。无认证场景由下一条测试覆盖。
    let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
    let mut ctx = HookCtx::request(WalOpType::Insert, "t", 1);
    ctx.principal = Some(Arc::new(Principal::super_admin("admin")));
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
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
    use crate::auth::session::{OpSensitivity, SessionPolicy};
    use crate::auth::{AuthSnapshot, scope_with_auth};

    let hook = FreshnessHook::new();

    // ─── 场景 1：Write 在 30min 窗口内 → Fresh → 放行 ───
    let now = freshness_now_secs();
    let fresh_snapshot = AuthSnapshot {
        session_id: "sess-fresh".into(),
        last_auth: now,                   // 刚验签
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
                msg.contains("re-sign") || msg.contains("freshness") || msg.contains("重签") || msg.contains("新鲜"),
                "拒绝信息应提示重签/新鲜度，实际: {}",
                msg
            );
        }
        other => panic!(
            "超窗 Write 应 ShortCircuit(PermissionDenied)，实际: {:?}",
            other
        ),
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

// ── RLS 单元测试 ──────────────────────────────────────────────────
// 覆盖：单条放行/拒绝、批量整批短路、AllowAll/DenyAll 性能契约、异构批量拒绝

/// 构造一个 WalEntry（测试用）
fn make_entry(table: &str, key: i64) -> WalEntry {
    use crate::storage::wal::{TxnId, WalLsn};
    WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        table.to_string(),
        key,
        vec![],
    )
}

/// 内存版 row owner resolver（测试用：table → key → owner 字符串）
#[derive(Default)]
struct InMemoryResolver {
    map: std::sync::Mutex<std::collections::HashMap<(String, i64), serde_json::Value>>,
}
impl InMemoryResolver {
    fn insert(&self, table: &str, key: i64, owner: &str) {
        self.map.lock().unwrap().insert(
            (table.to_string(), key),
            serde_json::Value::String(owner.to_string()),
        );
    }
}
impl super::RowOwnerResolver for InMemoryResolver {
    fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
        self.map
            .lock()
            .unwrap()
            .get(&(table.to_string(), key))
            .cloned()
    }
    fn lookup_many(&self, table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
        let m = self.map.lock().unwrap();
        Some(
            keys.iter()
                .map(|k| m.get(&(table.to_string(), *k)).cloned())
                .collect(),
        )
    }
}

#[test]
fn rls_allow_all_short_circuits_batch() {
    // AllowAll → 整批放行，**不调 resolver**（验证零成本契约）
    struct CountingResolver(std::sync::atomic::AtomicUsize);
    impl super::RowOwnerResolver for CountingResolver {
        fn lookup(&self, _: &str, _: i64) -> Option<serde_json::Value> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        }
        fn lookup_many(&self, _: &str, _: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(vec![])
        }
    }
    let counter = std::sync::Arc::new(CountingResolver(std::sync::atomic::AtomicUsize::new(0)));
    let hook = RlsHook::new(counter.clone(), Arc::new(RlsPolicy::AllowAll));
    let entries: Vec<WalEntry> = (0..8192).map(|i| make_entry("orders", i)).collect();
    let result = hook.before_gate_many(&entries);
    assert!(matches!(result, GateAction::Continue));
    // 关键断言：AllowAll 路径**不应调 resolver**（O(1) 短路）
    assert_eq!(
        counter.0.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "AllowAll 整批短路：lookup_many 必须 0 次调用"
    );
}

#[test]
fn rls_deny_all_short_circuits_batch() {
    let hook = RlsHook::new(Arc::new(NoopRowOwnerResolver), Arc::new(RlsPolicy::DenyAll));
    let entries: Vec<WalEntry> = (0..100).map(|i| make_entry("t", i)).collect();
    let result = hook.before_gate_many(&entries);
    assert!(matches!(result, GateAction::ShortCircuit(_)));
}

#[test]
fn rls_row_predicate_blocks_other_users_row() {
    // A 写 key=1（owner=B 的行）→ 拒绝
    // A 写 key=2（owner=A 的行）→ 放行
    let resolver = Arc::new(InMemoryResolver::default());
    resolver.insert("orders", 1, "user_B");
    resolver.insert("orders", 2, "user_A");
    let hook = RlsHook::new(
        resolver,
        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
    );
    // super_admin id 设为 user_A，模拟主体 A
    let mut ctx_a = HookCtx::request(WalOpType::Update, "orders", 1);
    ctx_a.principal = Some(Arc::new(Principal::super_admin("user_A")));
    assert!(
        matches!(hook.before_gate(&ctx_a), GateAction::ShortCircuit(_)),
        "A 改 B 的行必须被拒"
    );
    let mut ctx_a2 = HookCtx::request(WalOpType::Update, "orders", 2);
    ctx_a2.principal = Some(Arc::new(Principal::super_admin("user_A")));
    assert!(
        matches!(hook.before_gate(&ctx_a2), GateAction::Continue),
        "A 改自己的行必须放行"
    );
}

#[test]
fn rls_batch_rejects_mixed_owners_at_predicate_level() {
    // 验证 OwnerEqualsPredicate 纯函数语义：逐行求值时 owner 不匹配 → Deny
    let pred = OwnerEqualsPredicate;
    let owner_a = serde_json::Value::String("user_A".into());
    let owner_b = serde_json::Value::String("user_B".into());
    let p = Principal::super_admin("user_A");
    assert!(matches!(pred.eval(&p, Some(&owner_a)), RlsDecision::Allow));
    assert!(matches!(
        pred.eval(&p, Some(&owner_b)),
        RlsDecision::Deny(_)
    ));
    // owner 缺失：策略默认拒绝（fail-closed 行级）
    assert!(matches!(pred.eval(&p, None), RlsDecision::Deny(_)));
}

#[test]
fn rls_batch_rejects_heterogeneous_table() {
    // 异构批量：entry[0] = orders, entry[1] = users → 拒绝
    // （before_gate_many 走异构校验短路，**不依赖 task-local**）
    let hook = RlsHook::new(
        Arc::new(NoopRowOwnerResolver),
        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
    );
    let entries = vec![make_entry("orders", 1), make_entry("users", 2)];
    let result = hook.before_gate_many(&entries);
    assert!(matches!(result, GateAction::ShortCircuit(_)));
}

#[test]
fn compiled_policy_cache_returns_cached_on_second_call() {
    // 验证 (principal, table) → 编译后策略的缓存语义
    let compile_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cc = compile_count.clone();
    let cache = CompiledPolicyCache::new(Arc::new(move |_p, _t| {
        cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        RlsPolicy::AllowAll
    }));
    // 第一次：编译
    let p1 = cache.get("user_A", "orders");
    assert!(matches!(p1.as_ref(), RlsPolicy::AllowAll));
    assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    // 第二次同 key：命中 cache，**不调 compiler**
    let p2 = cache.get("user_A", "orders");
    assert!(matches!(p2.as_ref(), RlsPolicy::AllowAll));
    assert_eq!(
        compile_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "二次调用应命中缓存"
    );
    // 异 key：再次编译
    let _ = cache.get("user_B", "orders");
    assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 2);
    // invalidate → 下次回到编译路径
    cache.invalidate();
    let _ = cache.get("user_A", "orders");
    assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn authz_batch_rejects_heterogeneous_batch() {
    // 异构批量（不同 table）→ ShortCircuit（防御性）
    let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
    let entries = vec![make_entry("t1", 1), make_entry("t2", 2)];
    assert!(matches!(
        hook.before_gate_many(&entries),
        GateAction::ShortCircuit(_)
    ));
}

// ═══ 归属闸门（OwnershipGateHook）攻击测试 ═════════════════════════

use crate::auth::{RlsMode, set_rls_mode};
use crate::hooks::GateAction;

/// 三态内存 resolver（区别于上面的二态 InMemoryResolver）：
/// 可显式构造 Missing / NullOwner / Owner 任意组合。
#[derive(Default)]
struct TriStateResolver {
    map: std::sync::Mutex<std::collections::HashMap<(String, i64), super::RowOwnerLookup>>,
}
impl TriStateResolver {
    fn owner(&self, table: &str, key: i64, owner: &str) {
        self.map.lock().unwrap().insert(
            (table.to_string(), key),
            super::RowOwnerLookup::Owner(serde_json::Value::String(owner.to_string())),
        );
    }
    fn orphan(&self, table: &str, key: i64) {
        self.map
            .lock()
            .unwrap()
            .insert((table.to_string(), key), super::RowOwnerLookup::NullOwner);
    }
}
impl super::RowOwnerResolver for TriStateResolver {
    fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
        match self.lookup_row(table, key) {
            Some(super::RowOwnerLookup::Owner(v)) => Some(v),
            _ => None,
        }
    }
    fn lookup_many(&self, table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
        Some(keys.iter().map(|k| self.lookup(table, *k)).collect())
    }
    fn lookup_row(&self, table: &str, key: i64) -> Option<super::RowOwnerLookup> {
        self.map
            .lock()
            .unwrap()
            .get(&(table.to_string(), key))
            .cloned()
    }
}

fn user(id: &str, tenant: Option<&str>) -> Arc<Principal> {
    Arc::new(Principal {
        id: id.into(),
        kind: crate::auth::PrincipalKind::User,
        tenant_id: tenant.map(Into::into),
        roles: vec![],
        enabled: true,
    })
}

fn ownership_hook(resolver: Arc<TriStateResolver>) -> OwnershipGateHook {
    OwnershipGateHook::new(
        resolver,
        Arc::new(|table: &str| table == "orders"), // schema 探针：orders 有归属列
    )
}

/// RLS 模式复位 guard（全局态测试隔离：离开作用域恢复 off）。
/// 同时持有全局互斥锁——RLS_MODE 是进程级全局，并行测试下（--test-threads>1）
/// 须序列化所有触模式的测试，否则跨线程模式竞态（间歇性 FAILED）。
pub(crate) struct RlsModeGuard(parking_lot::MutexGuard<'static, ()>);
impl Drop for RlsModeGuard {
    fn drop(&mut self) {
        set_rls_mode(RlsMode::Off);
    }
}

/// 进程级序列化锁（惰性初始化）。rls.rs 内联覆盖测试同享此锁，
/// 与本文件触模式测试互斥（两处测试并行时防 RLS_MODE 竞态）。
pub(crate) static RLS_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(crate) fn owner_mode() -> RlsModeGuard {
    let guard = RLS_TEST_LOCK.lock();
    set_rls_mode(RlsMode::Owner);
    RlsModeGuard(guard)
}

/// off 档 + 全局锁（测试内需要显式 off 语义时用，避免裸 set 竞态）。
fn owner_off_locked() -> RlsModeGuard {
    let guard = RLS_TEST_LOCK.lock();
    set_rls_mode(RlsMode::Off);
    RlsModeGuard(guard)
}

/// B8：Insert 到他人已有 key（覆写写）→ 现有行 owner 不匹配 → 拒。
/// D1：Insert 到新 key（无现有行）→ 放行（章已在上游盖好）。
#[test]
fn ownership_gate_insert_overwrite_vs_fresh_key() {
    let _g = owner_mode();
    let resolver = Arc::new(TriStateResolver::default());
    resolver.owner("orders", 1, "t1:alice");
    let hook = ownership_hook(resolver);

    // 新 key=2（Missing）→ 放行。
    let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 2);
    ctx.principal = Some(user("alice", Some("t1")));
    assert!(
        matches!(hook.before_gate(&ctx), GateAction::Continue),
        "D1：Insert 新 key 应放行（章已盖，闸门不误杀）"
    );

    // 已有 key=1 属 alice，bob 覆写 → 拒（B8）。
    let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
    ctx.principal = Some(user("bob", Some("t1")));
    assert!(
        matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
        "B8：Insert 覆盖他人 key 应拒绝"
    );

    // 本人覆写 → 放行。
    let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
    ctx.principal = Some(user("alice", Some("t1")));
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
}

/// B8/D6：跨租户同 id 不可互覆（owner 值租户限定）+ 拒绝文案统一。
#[test]
fn ownership_gate_tenant_qualified_and_unified_deny() {
    let _g = owner_mode();
    let resolver = Arc::new(TriStateResolver::default());
    resolver.owner("orders", 1, "t1:alice");
    let hook = ownership_hook(resolver);

    // t2 租户的 alice（同 id 不同租户）→ owner 值不同 → 拒。
    let mut ctx = HookCtx::request(WalOpType::Update, "orders", 1);
    ctx.principal = Some(user("alice", Some("t2")));
    let action = hook.before_gate(&ctx);
    match action {
        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
            assert!(
                msg.contains(crate::auth::DENY_OR_MISSING),
                "D6：拒绝文案应统一为 DENY_OR_MISSING（实际 {msg}）"
            );
        }
        other => panic!("跨租户覆写应拒绝，实际 {other:?}"),
    }
}

/// 存量孤儿行（NullOwner）fail-closed；Update/Delete owner 不匹配拒；
/// 行不存在（no-op）放行。
#[test]
fn ownership_gate_orphan_and_update_delete_matrix() {
    let _g = owner_mode();
    let resolver = Arc::new(TriStateResolver::default());
    resolver.owner("orders", 1, "t1:alice");
    resolver.orphan("orders", 2); // 迁移前存量行（归属 NULL）
    let hook = ownership_hook(Arc::clone(&resolver));

    let alice = user("alice", Some("t1"));
    let bob = user("bob", Some("t1"));

    // 孤儿行：任何人（含"即将认领"的写者）都拒——仅超管可触碰。
    let mut ctx = HookCtx::request(WalOpType::Update, "orders", 2);
    ctx.principal = Some(Arc::clone(&bob));
    assert!(matches!(
        hook.before_gate(&ctx),
        GateAction::ShortCircuit(_)
    ));

    // 他人行 Update/Delete → 拒。
    for op in [WalOpType::Update, WalOpType::Delete] {
        let mut ctx = HookCtx::request(op, "orders", 1);
        ctx.principal = Some(Arc::clone(&bob));
        assert!(
            matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
            "{op:?} 他人行应拒绝"
        );
    }

    // 本人行 Update/Delete → 放行。
    for op in [WalOpType::Update, WalOpType::Delete] {
        let mut ctx = HookCtx::request(op, "orders", 1);
        ctx.principal = Some(Arc::clone(&alice));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
    }

    // 行不存在（no-op）→ 放行（无可保护对象）。
    let mut ctx = HookCtx::request(WalOpType::Delete, "orders", 999);
    ctx.principal = Some(bob);
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

    // 超管豁免（孤儿行也可触碰——迁移整理场景）。
    let mut ctx = HookCtx::request(WalOpType::Update, "orders", 2);
    ctx.principal = Some(Arc::new(Principal::super_admin("root")));
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
}

/// B10：owner 比较字节精确——大小写/前后缀仿冒均不匹配。
#[test]
fn ownership_gate_byte_exact_comparison() {
    let _g = owner_mode();
    let resolver = Arc::new(TriStateResolver::default());
    resolver.owner("orders", 1, "t1:alice");
    let hook = ownership_hook(resolver);

    // 仿冒变体（若比较做过归一化/前缀匹配会误放行）。
    for fake_id in [
        "Alice",
        "ALICE",
        "alice_",
        "t1:alice:",
        ":alice",
        "t1:alice ",
    ] {
        let mut ctx = HookCtx::request(WalOpType::Update, "orders", 1);
        ctx.principal = Some(user(fake_id, Some("t1")));
        assert!(
            matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
            "B10：owner 比较应字节精确，'{fake_id}' 不得匹配 't1:alice'"
        );
    }
}

/// off 档零开销：决策 Skip，不触 resolver；受保护表无 principal 在
/// owner 档 fail-closed（before_gate_many 同语义）。
#[tokio::test]
async fn ownership_gate_mode_and_fail_closed_matrix() {
    let resolver = Arc::new(TriStateResolver::default());
    let hook = ownership_hook(Arc::clone(&resolver));

    // off 档：Skip（无 principal 也放行——嵌入式默认零开销）。
    // （先拿全局锁再切模式——与其它 RLS 测试互斥。）
    let _off_g = owner_off_locked();
    let ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
    drop(_off_g);

    // owner 档 + 受保护表 + 无 principal → DenyAll（fail-closed）。
    let _g = owner_mode();
    let ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
    assert!(
        matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
        "受保护表无 principal 应 fail-closed"
    );

    // 无归属列表（legacy）owner 档放行（存量表语义）。
    let mut ctx = HookCtx::request(WalOpType::Insert, "legacy", 1);
    ctx.principal = Some(user("u", None));
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

    // 内部表永不过滤。
    let mut ctx = HookCtx::request(WalOpType::Insert, "__audit_log", 1);
    ctx.principal = Some(user("u", None));
    assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

    // 批量：owner 不匹配的行混入 → 整批拒（第 1/2 行定位信息）。
    // before_gate_many 的 principal 走 task-local（与生产构造点同 task），
    // 测试需在 scope 内执行。
    resolver.owner("orders", 1, "t1:alice");
    resolver.owner("orders", 2, "t1:bob");
    let entries = vec![make_entry("orders", 1), make_entry("orders", 2)];
    let action = crate::auth::principal_context::scope(
        Some(Principal {
            id: "alice".into(),
            kind: crate::auth::PrincipalKind::User,
            tenant_id: Some("t1".into()),
            roles: vec![],
            enabled: true,
        }),
        async { hook.before_gate_many(&entries) },
    )
    .await;
    match action {
        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
            assert!(
                msg.contains("row 2/2") || msg.contains("第 2/2 行"),
                "批量拒绝应定位到不匹配行（实际 {msg}）"
            );
        }
        other => panic!("owner 混批应整批拒绝，实际 {other:?}"),
    }
}

/// StorageRowOwnerResolver::owner_of_row 三态：短行（V3 旧行尾追加列）
/// 与 Null 值 → NullOwner；字符串 → Owner；无归属列 schema → NullOwner。
#[test]
fn storage_resolver_owner_of_row_tri_state() {
    use crate::storage::pks_backend::types::SmallStr;
    use crate::storage::pks_backend::{CompactValue, Row};

    let fields: Arc<Vec<String>> = Arc::new(vec![
        "id".into(),
        "name".into(),
        crate::auth::OWNER_FIELD.into(),
    ]);

    // 正常字符串归属（SmallStr 短串表示）。
    let row = Row::with_shared_fields(
        1,
        Arc::clone(&fields),
        vec![
            CompactValue::I64(1),
            CompactValue::Null,
            CompactValue::SmallStr(SmallStr::new("t1:alice").unwrap()),
        ]
        .into(),
    );
    assert_eq!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::Owner(serde_json::Value::String("t1:alice".into()))
    );

    // 长字符串（> SmallStr 内联长度）→ String 变体同样识别。
    let long_owner = format!("t1:{}", "a".repeat(40));
    let row = Row::with_shared_fields(
        5,
        Arc::clone(&fields),
        vec![
            CompactValue::I64(5),
            CompactValue::Null,
            CompactValue::String(long_owner.clone()),
        ]
        .into(),
    );
    assert_eq!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::Owner(serde_json::Value::String(long_owner))
    );

    // Null 归属（V3 bitmap 位 0 自动补 Null）→ 孤儿行。
    let row = Row::with_shared_fields(
        2,
        Arc::clone(&fields),
        vec![CompactValue::I64(2), CompactValue::Null, CompactValue::Null].into(),
    );
    assert_eq!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::NullOwner
    );

    // 短行（V3 旧数据尾追加列前：values 只有两列）→ 孤儿行。
    let row = Row::with_shared_fields(
        3,
        Arc::clone(&fields),
        vec![CompactValue::I64(3), CompactValue::Null].into(),
    );
    assert_eq!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::NullOwner
    );

    // schema 无归属列（旧 schema 行）→ 孤儿行（fail-closed 收敛）。
    let old_fields: Arc<Vec<String>> = Arc::new(vec!["id".into(), "name".into()]);
    let row = Row::with_shared_fields(
        4,
        old_fields,
        vec![CompactValue::I64(4), CompactValue::Null].into(),
    );
    assert_eq!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::NullOwner
    );

    // 类型异常（非字符串归属值）：按"值存在"处理——字节比较自然拒绝。
    let row = Row::with_shared_fields(
        6,
        Arc::clone(&fields),
        vec![
            CompactValue::I64(6),
            CompactValue::Null,
            CompactValue::I64(42),
        ]
        .into(),
    );
    assert!(matches!(
        super::StorageRowOwnerResolver::owner_of_row(&row),
        super::RowOwnerLookup::Owner(_)
    ));
}

/// on_behalf_of_extend 四象限：None / 未映射主体 / 映射到自身的 user / 真实 agent。
/// 全局注册表用一次性 agent id，测试后 unlink 清理（不泄入其它测试判定）。
#[test]
fn on_behalf_of_extend_four_quadrants() {
    use crate::auth::identity_group::global_registry;

    // ① 无 principal（系统操作）→ None
    assert!(super::on_behalf_of_extend(None).is_none());

    // ② 未映射主体（普通用户/孤立 agent）→ None
    let plain = Arc::new(Principal::super_admin("plain-user-onbehalf"));
    assert!(super::on_behalf_of_extend(Some(&plain)).is_none());

    // ③ 映射到自身的 user 语义（agent 链接到自己）→ None（无代写语义）
    let reg = global_registry();
    reg.link("self-loop-onbehalf", "self-loop-onbehalf");
    let self_loop = Arc::new(Principal::super_admin("self-loop-onbehalf"));
    assert!(super::on_behalf_of_extend(Some(&self_loop)).is_none());

    // ④ 真实 agent 映射 → {"on_behalf_of": "<user>"}
    reg.link("agent-ob-test", "xiaowang-onbehalf");
    let agent = Arc::new(Principal::super_admin("agent-ob-test"));
    assert_eq!(
        super::on_behalf_of_extend(Some(&agent)),
        Some(serde_json::json!({ "on_behalf_of": "xiaowang-onbehalf" }))
    );

    // 清理：不污染全局注册表（lib 测试同进程并行）。
    reg.unlink("agent-ob-test");
    reg.unlink("self-loop-onbehalf");
    assert!(super::on_behalf_of_extend(Some(&agent)).is_none());
}

// ── AlertWebhookHook（plan31 3.2）────────────────────────────────

fn alert_ctx(path: &str, agent: &str) -> crate::hooks::AccessCtx {
    crate::hooks::AccessCtx {
        method: "POST".into(),
        path: path.into(),
        agent_id: agent.into(),
        ip: None,
        principal_id: None,
        credential: String::new(),
    }
}

#[test]
fn alert_hook_triggers_at_threshold_and_cooldowns() {
    // 阈值 3、窗口 60s、冷却 300s。URL 非空启用计数（投递目标不可达也不影响——
    // 后台线程吞掉投递失败，只记 warn）。
    let hook = AlertWebhookHook::new(AlertWebhookConfig {
        url: "http://127.0.0.1:1/nonexistent".into(), // 端口 1 不可达，投递失败即弃
        threshold: 3,
        window_secs: 60,
        cooldown_secs: 300,
    });
    // 两次失败：未达阈值，不告警
    hook.on_access(
        &alert_ctx("/dsqp", "a"),
        crate::hooks::AccessResult::AuthFailed,
    );
    hook.on_access(
        &alert_ctx("/dsqp", "a"),
        crate::hooks::AccessResult::RateLimited,
    );
    // 第三次：达到阈值 → 触发（投递失败由后台线程消化）
    hook.on_access(&alert_ctx("/dsqp", "a"), crate::hooks::AccessResult::Denied);
    // 冷却期内第四、五次：计数继续但不重发（无法直接观测"没发"——用窗口计数
    // 语义验证：第六次仍在冷却期内，record 逻辑不再改 last_alert_ms）
    hook.on_access(
        &alert_ctx("/dsqp", "b"),
        crate::hooks::AccessResult::AuthFailed,
    );
    // success 不计数
    hook.on_access(
        &alert_ctx("/dsqp", "ok"),
        crate::hooks::AccessResult::Success,
    );
    let failures = hook.failures.lock();
    assert_eq!(
        failures.len(),
        4,
        "3 trigger + 1 after, success not counted"
    );
}

#[test]
fn alert_hook_window_evicts_expired() {
    let hook = AlertWebhookHook::new(AlertWebhookConfig {
        url: "http://127.0.0.1:1/x".into(),
        threshold: 100, // 永不触发，纯验证窗口滑动
        window_secs: 1,
        cooldown_secs: 0,
    });
    let t0 = AlertWebhookHook::now_ms();
    // 直接驱动 record_failure（绕过 on_access 的 now 取值）：
    // 5 次"当前时刻"失败 → 窗口内 5 条
    for _ in 0..5 {
        hook.record_failure(t0);
    }
    assert_eq!(hook.failures.lock().len(), 5);
    // 窗口外（+2s > window 1s）：旧条目被弹出，只剩新 1 条
    hook.record_failure(t0 + 2000);
    assert_eq!(hook.failures.lock().len(), 1);
}

#[test]
fn alert_hook_disabled_when_url_empty() {
    let hook = AlertWebhookHook::new(AlertWebhookConfig {
        url: String::new(),
        ..Default::default()
    });
    hook.on_access(
        &alert_ctx("/dsqp", "a"),
        crate::hooks::AccessResult::AuthFailed,
    );
    assert!(
        hook.failures.lock().is_empty(),
        "disabled hook must not count"
    );
}

// ── 批 14 B 段：hot_region / access_log / audit leader / util 纯函数 ──

/// HotRegionHook：DML after_wal 注册热区，DDL 跳过
#[test]
fn hot_region_hook_registers_dml_skips_ddl() {
    use crate::storage::pax_backend::hot_region::HotRegionManager;
    let mgr = std::sync::Arc::new(HotRegionManager::new());
    let hook = HotRegionHook::new(std::sync::Arc::clone(&mgr));

    // DML：注册热区（entry 存在 → is_evictable=false，ref=0 且未过期）
    let mut dml_ctx = HookCtx::request(WalOpType::Delete, "hot_t", 1);
    dml_ctx.table = "hot_t".into();
    hook.after_wal(&dml_ctx);
    assert!(!mgr.is_evictable("hot_t", 1), "DML 注册后 entry 在位");

    // DDL：CreateTable 跳过（无 entry → is_evictable=true 因无条目）
    let ddl_ctx = HookCtx::request(WalOpType::CreateTable, "ddl_t", 1);
    hook.after_wal(&ddl_ctx);
    assert!(mgr.is_evictable("ddl_t", 1), "DDL 不注册热区");
}

/// AccessLogHook：未 attach storage 时 record 静默丢弃（fail-open），attempt/success 均不 panic
#[test]
fn access_log_hook_fail_open_without_storage() {
    use crate::protocol::audit_log::AuditLogManager;
    let hook = AccessLogHook::new(std::sync::Arc::new(AuditLogManager::new()));
    for result in [
        crate::hooks::AccessResult::Attempt,
        crate::hooks::AccessResult::AuthFailed,
        crate::hooks::AccessResult::Success,
    ] {
        let ctx = super::AccessCtx {
            method: "POST".into(),
            path: "/dsqp".into(),
            agent_id: "agent-1".into(),
            ip: Some("127.0.0.1".into()),
            principal_id: None,
            credential: String::new(),
        };
        hook.on_access(&ctx, result);
    }
}

/// 捕获型 WriteLogger：记录 LogContext 供断言
struct CapturingLogger {
    log: std::sync::Arc<std::sync::Mutex<Vec<crate::hooks::write_logger::LogContext>>>,
}
impl crate::hooks::write_logger::WriteLogger for CapturingLogger {
    fn log_write(&self, ctx: &crate::hooks::write_logger::LogContext) {
        self.log.lock().unwrap().push(crate::hooks::write_logger::LogContext {
            agent_id: ctx.agent_id.clone(),
            operation: ctx.operation.clone(),
            table: ctx.table.clone(),
            filters: std::collections::HashMap::new(),
            result: ctx.result.clone(),
            rows_affected: ctx.rows_affected,
            trace_id: None,
            ip: None,
            extend: None,
        });
    }
}

/// AuditLeaderHook：DML after_gate 记日志（agent 兜底 system），DDL 跳过
#[test]
fn audit_leader_dml_logged_ddl_skipped() {
    use crate::hooks::adapters::AuditLeaderHook as ALH;
    use crate::hooks::write_logger::WriteLogger;
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = crate::hooks::adapters::AuditLeaderHook::new(vec![std::sync::Arc::new(
        CapturingLogger { log: std::sync::Arc::clone(&log) },
    )]);

    // Delete（DML）→ 记录，principal=None → agent_id="system"
    let mut ctx = HookCtx::request(WalOpType::Delete, "orders", 5);
    ctx.table = "orders".into();
    hook.after_gate(&ctx);
    {
        let captured = log.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].operation, "delete");
        assert_eq!(captured[0].agent_id, "system");
        assert_eq!(captured[0].table, "orders");
    }

    // CreateTable（DDL）→ 跳过
    let ddl_ctx = HookCtx::request(WalOpType::CreateTable, "new_t", 0);
    hook.after_gate(&ddl_ctx);
    assert_eq!(log.lock().unwrap().len(), 1, "DDL 不走请求层审计");
}

/// util::map_wal_op_to_dsqp 全映射矩阵
#[test]
fn map_wal_op_to_dsqp_matrix() {
    use crate::protocol::DsqpOperation;
    use crate::storage::wal::WalOpType;
    assert_eq!(
        super::util::map_wal_op_to_dsqp(&WalOpType::Insert),
        Some(DsqpOperation::Insert)
    );
    assert_eq!(
        super::util::map_wal_op_to_dsqp(&WalOpType::Update),
        Some(DsqpOperation::Update)
    );
    assert_eq!(
        super::util::map_wal_op_to_dsqp(&WalOpType::Delete),
        Some(DsqpOperation::Delete)
    );
    assert_eq!(
        super::util::map_wal_op_to_dsqp(&WalOpType::DropTable),
        Some(DsqpOperation::DropTable)
    );
    assert_eq!(
        super::util::map_wal_op_to_dsqp(&WalOpType::CreateTable),
        Some(DsqpOperation::ColumnarCreate),
        "CreateTable → ColumnarCreate（DDL 闸门 P0 修复锚）"
    );
    // 非用户操作 → None（AuthzHook fail-closed 防护面）
    assert_eq!(super::util::map_wal_op_to_dsqp(&WalOpType::Begin), None);
}

/// util::wal_op_to_audit_str 映射 + freshness_now_secs 非负
#[test]
fn wal_op_to_audit_str_matrix() {
    use crate::storage::wal::WalOpType;
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::Insert), "insert");
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::Update), "update");
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::Delete), "delete");
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::CreateTable), "create_table");
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::DropTable), "drop_table");
    assert_eq!(super::util::wal_op_to_audit_str(&WalOpType::Begin), "", "非用户操作空串");
    assert!(super::util::freshness_now_secs() > 0);
}

// ── 跨内联 mod 共享夹具（§11.90）：最小 get 存储垫片 ────────────────────
// cdc.rs 等内联覆盖测试复用；签名对齐 storage_trait.rs MinimalBackend 必实现集。

/// 最小带状态后端：只为 get 服务（其余方法吃 trait 垫片）；
/// fail_get 开关模拟存储瞬态。
pub(crate) struct StorageGetMock {
    pub rows: std::collections::HashMap<(String, i64), std::sync::Arc<crate::storage::pks_backend::Row>>,
    pub fail_get: bool,
    /// scan 返回的预置行集（IntentPolicyStore::load_from_table 等扫描面用）
    pub scan_rows: Vec<crate::storage::pks_backend::Row>,
}

impl StorageGetMock {
    /// 空库构造（new_value 路径测试用）
    pub fn empty() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            rows: std::collections::HashMap::new(),
            fail_get: false,
            scan_rows: vec![],
        })
    }
}

impl crate::storage::pks_backend::StorageBackend for StorageGetMock {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn create_table(
        &self,
        _entity: &crate::entity::EntityDef,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _table: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        _table: &str,
        _key: i64,
        _values: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn get_raw(
        &self,
        _table: &str,
        _key: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(
        &self,
        table: &str,
        key: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
        if self.fail_get {
            return Err(crate::error::PksError::InvalidOperation(
                "storage transient".into(),
            ));
        }
        Ok(self
            .rows
            .get(&(table.to_string(), key))
            .cloned())
    }
    fn update_binary(
        &self,
        _table: &str,
        _key: i64,
        _updates: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update(
        &self,
        _table: &str,
        _key: i64,
        _values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _table: &str,
        _key: i64,
        _atomic: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _table: &str, _key: i64) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn scan(
        &self,
        table: &str,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        // 策略系统表走预置行集；其余表空（与 get 的 rows 语义分离）
        if table == "__pks_intent_policy" {
            Ok(self.scan_rows.clone())
        } else {
            Ok(vec![])
        }
    }
    fn scan_raw(&self, _table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(vec![])
    }
    fn scan_projected(
        &self,
        _table: &str,
        _fields: &[String],
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(vec![])
    }
    fn scan_filtered(
        &self,
        _table: &str,
        _filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(vec![])
    }
    fn scan_range(
        &self,
        _table: &str,
        _start: i64,
        _end: i64,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(vec![])
    }
    fn count(&self, _table: &str) -> crate::error::PksResult<u64> {
        Ok(0)
    }
    fn flush(&self) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn begin(
        &self,
        _txn_id: &str,
    ) -> crate::error::PksResult<pks_common::transaction::Transaction> {
        Ok(pks_common::transaction::Transaction {
            txn_id: _txn_id.to_string(),
            status: pks_common::transaction::TransactionStatus::Active,
            snapshot: Default::default(),
            begin_ts: 0,
            commit_ts: None,
            // plan61 P1.1 加字段时未同步本 mock，补默认 RR
            isolation_level: Default::default(),
        })
    }
    fn commit(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
}
