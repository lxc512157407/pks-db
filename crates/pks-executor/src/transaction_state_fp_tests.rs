//! 事务状态机 failpoint 套件（plan41.1 P0：executor failpoint 目标 85%）。
//!
//! 被测：transaction.rs 注入点 `txn_flush_workspace`（P2x 刷盘失败清偿）+
//! `txn_commit_storage`（P2x 存储提交失败清偿）+ 中毒锁 B76 传播 + TOCTOU
//! 闸门拒绝 + OCC abort 全清偿对称性。
//!
//! 不变式（每条注入都钉死清偿契约，防锁泄漏/半提交回归）：
//! 1. 注入必须让 COMMIT 报 Err（不得假成功）
//! 2. 失败后完整清偿：workspace 取空 + TTL 时间表清除 + 表写锁释放 + 数据不落盘
//! 3. 注入关闭后系统恢复可用（新事务全流程通过）

#![cfg(feature = "failpoints")]

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// fail-rs 全局注册表竞态防护（与 storage group_commit_failpoints_tests 同款）：
/// 并行测试互相武装/解除对方注入点，必须串行。
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn req(op: DsqpOperation, txn: Option<&str>) -> DsqpRequest {
    let mut via = HashMap::new();
    if let Some(t) = txn {
        via.insert("transaction_id".to_string(), t.to_string());
    }
    DsqpRequest {
        operation: op,
        table: "tx".into(),
        via,
        data: json!({}),
        ..Default::default()
    }
}

fn begin(e: &DsqpExecutor) -> String {
    let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string()
}

fn buffered_insert(e: &DsqpExecutor, txn: &str, id: i64) {
    let mut ins = req(DsqpOperation::Insert, Some(txn));
    ins.data = json!({"id": id, "val": id * 10});
    e.execute(&ins).expect("txn buffered insert");
}

/// 注入后 COMMIT 失败的完整清偿契约（flush / commit 两注入点共用）：
/// workspace 空 + TTL 表清 + 数据不落盘 + 二次 commit 报 unknown（僵尸终结）。
fn assert_failed_commit_full_cleanup(e: &DsqpExecutor, txn: &str) {
    // workspace 已取走（丢弃），不残留
    assert!(
        e.take_workspace(txn).is_none(),
        "失败后 workspace 必须已清偿（P2x 契约）"
    );
    // TTL 时间表清除：二次 commit 报 unknown transaction（而非 timed out / 成功）
    let second = e.execute(&req(DsqpOperation::Commit, Some(txn)));
    let s = second.err().expect("二次 commit 必须显式报错").to_string();
    assert!(
        s.contains("unknown transaction"),
        "清偿后 start_times 必须已移除（僵尸终结），got: {s}"
    );
    // 数据不落盘
    let scan = e.storage.scan("tx").expect("scan");
    assert!(scan.is_empty(), "注入失败的事务数据不得落盘，got {} 行", scan.len());
}

/// 属性 1+2：txn_flush_workspace 注入让 COMMIT 报 Err + 完整清偿
#[test]
fn flush_injection_fails_commit_and_full_cleanup() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        buffered_insert(e, &txn, 1);

        fail::cfg("txn_flush_workspace", "return").unwrap();
        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        fail::cfg("txn_flush_workspace", "off").unwrap();

        let err = r.err().expect("注入期间 COMMIT 必须报 Err（不得假成功）");
        assert!(
            err.to_string().contains("txn_flush_workspace"),
            "错误须来自注入点，got: {err}"
        );
        assert_failed_commit_full_cleanup(e, &txn);
    })
}

/// 属性 3：注入关闭后系统恢复可用——新事务全流程（begin→insert→commit）照常，
/// 数据正常落盘（后台/状态机无残留坏状态）
#[test]
fn flush_injection_recovery_new_txn_flow_ok() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        // 先制造一次注入失败
        let txn = begin(e);
        buffered_insert(e, &txn, 1);
        fail::cfg("txn_flush_workspace", "return").unwrap();
        let _ = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        fail::cfg("txn_flush_workspace", "off").unwrap();

        // 恢复后新事务全流程通过
        let txn2 = begin(e);
        buffered_insert(e, &txn2, 2);
        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn2)));
        assert!(r.is_ok(), "注入关闭后新事务必须可提交，got: {:?}", r.err());
        let scan = e.storage.scan("tx").expect("scan");
        assert_eq!(scan.len(), 1, "恢复后的提交必须落盘且仅落本事务的行");
    })
}

/// P2x 反死锁主契约：flush 失败清偿必须释放表写锁——否则第二个事务对同表的
/// 缓冲 insert 卡 TABLE_LOCK_TIMEOUT(5s)（tpcc 高冲突全局挂死的回归钉）。
#[test]
fn flush_failure_releases_table_write_locks() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        let txn1 = begin(e);
        buffered_insert(e, &txn1, 1); // txn1 持有 tx 表写锁
        fail::cfg("txn_flush_workspace", "return").unwrap();
        let _ = e.execute(&req(DsqpOperation::Commit, Some(&txn1)));
        fail::cfg("txn_flush_workspace", "off").unwrap();

        // 锁若泄漏，此处缓冲 insert 5s 超时报错
        let txn2 = begin(e);
        buffered_insert(e, &txn2, 2);
        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn2)));
        assert!(r.is_ok(), "清偿后表写锁必须已释放（P2x 反死锁），got: {:?}", r.err());
    })
}

/// 失败清偿后的僵尸不可借尸还魂：显式 ROLLBACK 对已终结事务报错
/// （start_times 已清，rollback 走 storage not found 路径）
#[test]
fn zombie_after_failed_commit_cannot_rollback() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        buffered_insert(e, &txn, 1);
        fail::cfg("txn_flush_workspace", "return").unwrap();
        let _ = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        fail::cfg("txn_flush_workspace", "off").unwrap();

        let r = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
        assert!(r.is_err(), "已清偿僵尸的 rollback 必须显式报错（不可静默复活）");
    })
}

/// txn_commit_storage 注入：刷盘已完成后存储 commit 失败——清偿必须 undo 已刷盘
/// 部分（storage.rollback 消费 txn_journal），数据不落盘且锁不泄漏。
#[test]
fn commit_storage_injection_undo_flushed_writes() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        buffered_insert(e, &txn, 1);

        fail::cfg("txn_commit_storage", "return").unwrap();
        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        fail::cfg("txn_commit_storage", "off").unwrap();

        let err = r.err().expect("注入期间 COMMIT 必须报 Err");
        assert!(
            err.to_string().contains("txn_commit_storage"),
            "错误须来自注入点，got: {err}"
        );
        assert_failed_commit_full_cleanup(e, &txn);
    })
}

/// B76：TTL 时间表写锁中毒时 commit 必须传播 TransactionError（不得 unwrap 崩
/// 进程、不得静默跳过 TTL 检查）。check_txn_ttl 的 into_inner 恢复分支同被覆盖。
#[test]
fn poisoned_timesheet_commit_propagates_b76() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        let lock = e.txn_start_times();
        // 用持锁 panic 毒化写锁：guard 必须在 catch_unwind 闭包内——panic
        // 展开 drop guard 才会标记中毒（guard 在外层则 unwind 不经过它）。
        std::thread::scope(|s| {
            s.spawn(|| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = lock.write().expect("首写不中毒");
                    panic!("deliberate poison for b76 test");
                }));
            });
        });

        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        let err = r.err().expect("中毒锁 commit 必须报 Err（B76 传播）");
        assert!(
            err.to_string().contains("timetable lock"),
            "错误须为 timetable lock 中毒传播，got: {err}"
        );
    })
}

/// 只拒批量闸门（before_gate_many）的钩子：精准命中 COMMIT 刷盘重过闸门面，
/// 不拦 dispatch 单条路径（缓冲期照常入 workspace）。
struct DenyBatchGateHook;

impl pks_hooks::PksHook for DenyBatchGateHook {
    fn name(&self) -> &'static str {
        "deny_batch_gate_fp_test"
    }
    fn before_gate_many(
        &self,
        _entries: &[crate::storage::wal::WalEntry],
    ) -> pks_hooks::GateAction {
        pks_hooks::GateAction::ShortCircuit(Err(crate::error::PksError::PermissionDenied(
            "denied at commit re-gate (fp test)".into(),
        )))
    }
}

/// TOCTOU 重过闸门拒绝：COMMIT 面整批拒绝 → 事务保持活跃（peek 不取走，
/// 缓冲数据不丢），ROLLBACK 是可用出口（不丢缓冲的清偿路径）。
#[test]
fn gate_deny_at_commit_keeps_txn_alive_then_rollback() {
    // 完整 executor：authorizer（管理面放行）+ deny 批量闸门（COMMIT 重过面拒绝）
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let reg = Arc::new(pks_hooks::HookRegistry::new().with(Arc::new(DenyBatchGateHook)));
    let e = DsqpExecutor::new(storage)
        .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        ))))
        .with_hook_registry(reg);
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity);
    let _ = e.storage.create_table(&EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    });

    as_admin(&e, |e| {
        let txn = begin(e);
        buffered_insert(e, &txn, 1);

        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        let err = r.err().expect("闸门拒绝的 COMMIT 必须报 Err");
        assert!(
            err.to_string().contains("denied") || err.to_string().contains("denied at"),
            "错误须来自闸门拒绝，got: {err}"
        );

        // 关键契约：拒绝时 workspace 未取走（事务仍活跃，缓冲不丢）
        let ws = e.peek_workspace(&txn).expect("拒绝后事务必须仍活跃");
        let has_pending = ws
            .tables
            .get("tx")
            .map(|tw| !tw.pending.is_empty())
            .unwrap_or(false);
        assert!(has_pending, "拒绝时缓冲数据必须保留（peek 不取走语义）");

        // ROLLBACK 是出口：显式回滚成功 + 数据不落盘
        let rb = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
        assert!(rb.is_ok(), "拒绝后 ROLLBACK 必须成功，got: {:?}", rb.err());
        assert!(
            e.storage.scan("tx").expect("scan").is_empty(),
            "被拒事务的数据不得落盘"
        );
    })
}

/// OCC 冲突 abort 的清偿对称性（对齐 P2x 失败路径）：
/// 检出冲突 → 报 Err + workspace 取空 + TTL 清 + 锁释放 + 并发方数据不被覆盖。
#[test]
fn occ_conflict_abort_full_cleanup_symmetry() {
    let e = executor();
    let storage = e.storage.clone();
    as_admin(&e, |e| {
        // 自动提交基线行 v=100
        let mut pre = req(DsqpOperation::Insert, None);
        pre.data = json!({"id": 1, "v": 100});
        e.execute(&pre).expect("pre insert");

        // 事务内 PK 点查入快照
        let txn = begin(e);
        let mut sel = req(DsqpOperation::Select, Some(&txn));
        sel.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        e.execute(&sel).expect("point select into snapshot");

        // 并发方直接改存储 v=200
        storage
            .update("tx", 1, HashMap::from([("v".to_string(), json!(200))]))
            .expect("concurrent update");

        // 事务内缓冲 update v=300
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"id": 1, "v": 300});
        e.execute(&upd).expect("buffered update");

        // COMMIT：检出冲突报 Err
        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        let err = r.err().expect("OCC 冲突必须拒绝提交");
        assert!(
            err.to_string().contains("OCC") || err.to_string().contains("conflict"),
            "错误须为 OCC 冲突，got: {err}"
        );

        // 清偿对称性：workspace 空 + TTL 清（二次 commit unknown）
        assert!(e.take_workspace(&txn).is_none(), "OCC abort 必须取走 workspace");
        let second = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        assert!(
            second.err().unwrap().to_string().contains("unknown transaction"),
            "OCC abort 后 TTL 表必须已清"
        );
        // 并发方成果不被覆盖（lost-update prevention 的数据面证据）
        let row = storage.get("tx", 1).expect("get").expect("row exists");
        let v = row.get("v").expect("v field").to_json_value();
        assert_eq!(v, json!(200), "并发方更新不得被过期快照覆盖");
        // 锁释放：新事务同表全流程可用
        let txn2 = begin(e);
        buffered_insert(e, &txn2, 2);
        assert!(
            e.execute(&req(DsqpOperation::Commit, Some(&txn2))).is_ok(),
            "OCC abort 后表写锁必须已释放"
        );
    })
}
