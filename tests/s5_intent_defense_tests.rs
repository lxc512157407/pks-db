//! v1.6 S5：IntentDefenseHook 防线钩子测试
//!
//! 验证防线语义（plan37 §S5）：
//! - enforce 档表写入缺「意图放行戳」→ 拦截（fail-closed，SQL 直写绕闸场景）
//! - enforce 档表写入持戳 → 放行（主闸门已确认）
//! - observe 档 / 无策略 → 放行（防线只针对 enforce）
//! - 非写操作（Select 等）→ 放行
//!
//! 戳机制：thread_local（同 dispatch 调用栈盖章）；HookCtx 模拟
//! leader_dml 的 before_gate 挂载点上下文。

use pks_db::hooks::adapters::IntentDefenseHook;
use pks_db::hooks::{GateAction, HookCtx, HookRegistry, PksHook};
use pks_db::executor::intent_gate::{
    ensure_intent_policy_table, stamp_intent_pass, GovernanceMode, IntentPolicy,
    IntentPolicyStore, SYS_INTENT_POLICY,
};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::StorageBackend;
use pks_db::storage::wal::WalOpType;
use dashmap::DashMap;
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::graph::RelationGraph;
use std::sync::Arc;

/// ensure 策略表 + 建策略（模拟 admin set_intent_policy 完整链路）。
fn set_policy(backend: &Arc<PaxBackend>, table: &str, mode: GovernanceMode) {
    let entity_graph = DashMap::<String, EntityDef>::new();
    let relation_graph = Arc::new(RelationGraph::new());
    let storage: Arc<dyn StorageBackend> = Arc::clone(backend) as Arc<dyn StorageBackend>;
    ensure_intent_policy_table(&storage, &entity_graph, &relation_graph)
        .expect("ensure 策略表应成功");
    let store = IntentPolicyStore::new(Arc::clone(backend) as _);
    let policy = IntentPolicy {
        governance_mode: mode,
        ..Default::default()
    };
    store
        .set(table, &policy, "s5-test")
        .expect("写策略应成功");
}

fn insert_ctx(table: &str) -> HookCtx {
    HookCtx::request(WalOpType::Insert, table, 1)
}

#[test]
fn s5_enforce_write_without_stamp_denied() {
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "guarded", GovernanceMode::Enforce);

    let hook = IntentDefenseHook::new(Arc::clone(&backend) as _);
    // 无戳（未走 dispatch 意图闸门）——防线拦截
    match hook.before_gate(&insert_ctx("guarded")) {
        GateAction::ShortCircuit(Err(e)) => {
            let msg = e.to_string();
            assert!(msg.contains("intent defense"), "错误消息应为意图防线语义: {msg}");
            assert!(msg.contains("guarded"), "错误消息应含表名: {msg}");
        }
        other => panic!("enforce 缺戳写入应被拦截，实际: {other:?}"),
    }
}

#[test]
fn s5_enforce_write_with_stamp_allowed() {
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "guarded", GovernanceMode::Enforce);

    let hook = IntentDefenseHook::new(Arc::clone(&backend) as _);
    // 同栈盖章（模拟 dispatch 意图闸门通过后的调用链）
    {
        let _guard = stamp_intent_pass();
        match hook.before_gate(&insert_ctx("guarded")) {
            GateAction::Continue => {}
            other => panic!("enforce 持戳写入应放行，实际: {other:?}"),
        }
    }
    // guard drop 后戳失效——防线恢复拦截
    match hook.before_gate(&insert_ctx("guarded")) {
        GateAction::ShortCircuit(Err(_)) => {}
        other => panic!("guard drop 后应恢复拦截，实际: {other:?}"),
    }
}

#[test]
fn s5_observe_and_no_policy_allowed() {
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "observed_table", GovernanceMode::Observe);

    let hook = IntentDefenseHook::new(Arc::clone(&backend) as _);
    // observe 档：无戳也放行（防线只针对 enforce）
    match hook.before_gate(&insert_ctx("observed_table")) {
        GateAction::Continue => {}
        other => panic!("observe 档应放行，实际: {other:?}"),
    }
    // 无策略表：放行
    match hook.before_gate(&insert_ctx("free_table")) {
        GateAction::Continue => {}
        other => panic!("无策略表应放行，实际: {other:?}"),
    }
}

#[test]
fn s5_read_ops_not_gated() {
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "guarded", GovernanceMode::Enforce);

    let hook = IntentDefenseHook::new(Arc::clone(&backend) as _);
    // Begin/Commit/Checkpoint 非用户写——不归意图防线管
    for op in [WalOpType::Begin, WalOpType::Commit, WalOpType::Checkpoint] {
        let ctx = HookCtx::request(op, "guarded", 1);
        match hook.before_gate(&ctx) {
            GateAction::Continue => {}
            other => panic!("{op:?} 非写操作应放行，实际: {other:?}"),
        }
    }
}

#[test]
fn s5_hook_registry_integration() {
    // 防线钩子按 PksHook 挂载 HookRegistry 后，run_before_gate 短路语义正确。
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "guarded", GovernanceMode::Enforce);

    let reg = HookRegistry::new().with(Arc::new(IntentDefenseHook::new(
        Arc::clone(&backend) as _,
    )));
    let result = reg.run_before_gate(&insert_ctx("guarded"));
    assert!(
        result.is_some_and(|r| r.is_err()),
        "经 HookRegistry 挂载后 enforce 缺戳写入应短路返回错误"
    );
}

#[test]
fn s5_policy_store_roundtrip_via_hook_storage() {
    // 策略经 ensure+set 落盘后，防线钩子的独立 store 能从系统表回源读到同一策略。
    let backend = Arc::new(PaxBackend::new());
    set_policy(&backend, "roundtrip", GovernanceMode::Enforce);

    let store = IntentPolicyStore::new(Arc::clone(&backend) as _);
    let policy = store.get("roundtrip").expect("读策略应成功");
    let policy = policy.expect("策略应存在");
    assert_eq!(policy.governance_mode, GovernanceMode::Enforce);
    // 系统表确实被 ensure 出来（scan 能扫到策略行）
    let rows = backend.scan(SYS_INTENT_POLICY).expect("scan 策略表应成功");
    assert!(!rows.is_empty(), "__pks_intent_policy 应已有策略行");
}
