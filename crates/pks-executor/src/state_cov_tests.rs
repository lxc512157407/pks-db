//! state.rs 补充单元测试（plan41.1 P0 批次D：执行器状态机深处清偿）。
//!
//! 覆盖：auto_id 恢复下限、generation fencing、表级 2PL 包装
//! （acquire/holds/release + mark/unmark 簿记）、工作集缓冲合并语义
//! （insert+update patch/put 叠加、delete 覆盖、update-after-delete 忽略、
//! B7 owner 列剥离）、workspace 谓词、execute_batch 错误收集、
//! execute_batch_transaction 单分片全分支（全成功提交 / 中途失败回滚 /
//! 事务管理 op 拒绝 / Err 传播）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpBatchTransaction, DsqpRequest};
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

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

fn admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

// ===== auto_id 恢复下限 =====

#[test]
fn recover_auto_id_raises_floor_above_existing() {
    let e = executor();
    let before = e.next_auto_id("rt");
    e.recover_auto_id_for_table("rt", before + 100);
    let after = e.next_auto_id("rt");
    assert!(after > before + 100, "恢复后 next 必须越过 max_existing: {after}");
    // 恢复一个更小的值不得回卷
    e.recover_auto_id_for_table("rt", 1);
    let after2 = e.next_auto_id("rt");
    assert!(after2 > after, "更小的 max_existing 不得回卷计数");
}

// ===== generation fencing =====

#[test]
fn generation_bump_monotonic_and_isolated() {
    let e = executor();
    assert_eq!(e.read_generation("g"), 0);
    assert_eq!(e.bump_generation("g"), 1);
    assert_eq!(e.read_generation("g"), 1);
    assert_eq!(e.bump_generation("g"), 2);
    assert_eq!(e.read_generation("other"), 0, "表间隔离");
}

// ===== 表级 2PL 包装 =====

#[test]
fn write_lock_hold_release_cycle() {
    let e = executor();
    admin(&e, |e| {
        assert!(!e.holds_write_lock("wtxn", "tx"));
        e.acquire_write_lock("tx", Some("wtxn"))
            .expect("空闲表立即获锁");
        assert!(e.holds_write_lock("wtxn", "tx"), "持锁登记可见");
        e.release_all_write_locks("wtxn");
        assert!(!e.holds_write_lock("wtxn", "tx"), "释放后不再持有");
        // 重复释放：无操作不 panic
        e.release_all_write_locks("wtxn");
    })
}

#[test]
fn held_write_table_mark_unmark() {
    let e = executor();
    admin(&e, |e| {
        // mark 簿记：登记后 holds 查询可命中（与真实 guard 分离的辅助面）
        e.mark_held_write_table("mtxn", "tx");
        assert!(e.holds_write_lock("mtxn", "tx"), "mark 后视为持有");
        e.unmark_held_write_tables("mtxn");
        assert!(!e.holds_write_lock("mtxn", "tx"), "unmark 后清除");
    })
}

// ===== 工作集缓冲合并语义 =====

fn pending_values(e: &DsqpExecutor, txn: &str) -> HashMap<String, serde_json::Value> {
    use crate::write_buffer::PendingWrite;
    let ws = e.peek_workspace(txn).expect("ws");
    let tw = ws.tables.get("tx").expect("tw");
    match tw.pending.get(&1) {
        Some(PendingWrite::Insert { values, .. }) => values.clone(),
        Some(PendingWrite::Update { values, .. }) => values.clone(),
        Some(PendingWrite::Delete { .. }) => HashMap::new(),
        None => HashMap::new(),
    }
}

fn pending_is_delete(e: &DsqpExecutor, txn: &str) -> bool {
    use crate::write_buffer::PendingWrite;
    e.peek_workspace(txn)
        .and_then(|ws| ws.tables.get("tx").cloned())
        .map(|tw| matches!(tw.pending.get(&1), Some(PendingWrite::Delete { .. })))
        .unwrap_or(false)
}

#[test]
fn buffer_insert_then_patch_update_merges_into_insert() {
    let e = executor();
    e.buffer_insert(
        "b1",
        "tx",
        1,
        HashMap::from([("a".to_string(), json!(1)), ("b".to_string(), json!(2))]),
        None,
    );
    assert!(e.workspace_has_pending_insert("b1", "tx", 1));
    e.buffer_update(
        "b1",
        "tx",
        1,
        HashMap::from([("b".to_string(), json!(20)), ("c".to_string(), json!(3))]),
        false, // patch
    );
    let vals = pending_values(&e, "b1");
    assert_eq!(vals.get("a"), Some(&json!(1)), "insert 字段保留");
    assert_eq!(vals.get("b"), Some(&json!(20)), "patch 覆盖同名字段");
    assert_eq!(vals.get("c"), Some(&json!(3)), "patch 追加新字段");
    assert!(
        e.workspace_has_pending_insert("b1", "tx", 1),
        "合并后仍是 Insert 语义"
    );
}

#[test]
fn buffer_put_update_replaces_insert_values() {
    let e = executor();
    e.buffer_insert("b2", "tx", 1, HashMap::from([("a".to_string(), json!(1))]), None);
    e.buffer_update("b2", "tx", 1, HashMap::from([("z".to_string(), json!(9))]), true);
    let vals = pending_values(&e, "b2");
    assert_eq!(vals, HashMap::from([("z".to_string(), json!(9))]), "put 整行替换 insert values");
}

#[test]
fn buffer_patch_on_patch_accumulates_and_put_overrides() {
    let e = executor();
    e.buffer_update("b3", "tx", 1, HashMap::from([("a".to_string(), json!(1))]), false);
    e.buffer_update("b3", "tx", 1, HashMap::from([("b".to_string(), json!(2))]), false);
    let vals = pending_values(&e, "b3");
    assert_eq!(vals.get("a"), Some(&json!(1)), "多次 patch 累积不丢字段");
    assert_eq!(vals.get("b"), Some(&json!(2)));
    // 前_patch 后_put：整行替换且语义为 put
    e.buffer_update("b3", "tx", 1, HashMap::from([("c".to_string(), json!(3))]), true);
    let vals = pending_values(&e, "b3");
    assert_eq!(vals, HashMap::from([("c".to_string(), json!(3))]));
}

#[test]
fn buffer_delete_overrides_and_update_after_delete_ignored() {
    let e = executor();
    e.buffer_insert("b4", "tx", 1, HashMap::from([("a".to_string(), json!(1))]), None);
    e.buffer_delete("b4", "tx", 1);
    assert!(pending_is_delete(&e, "b4"), "delete 覆盖 pending insert");
    assert!(!e.workspace_has_pending_insert("b4", "tx", 1));
    // update-after-delete：忽略（行已删）
    e.buffer_update("b4", "tx", 1, HashMap::from([("x".to_string(), json!(1))]), false);
    assert!(pending_is_delete(&e, "b4"), "delete 后 update 不得复活为 Update");
    assert!(e.workspace_is_deleted("b4", "tx", 1));
    // 未知 txn 谓词恒 false
    assert!(!e.workspace_is_deleted("ghost", "tx", 1));
    assert!(!e.workspace_has_pending_insert("ghost", "tx", 1));
}

#[test]
fn buffer_update_strips_owner_column_b7() {
    let e = executor();
    // B7：Update 永不改归属列——SET 里的 _pks_owner 剥离
    e.buffer_update(
        "b5",
        "tx",
        1,
        HashMap::from([
            ("a".to_string(), json!(1)),
            ("_pks_owner".to_string(), json!("attacker")),
        ]),
        false,
    );
    let vals = pending_values(&e, "b5");
    assert!(!vals.contains_key("_pks_owner"), "归属列必须剥离");
    assert_eq!(vals.get("a"), Some(&json!(1)));
}

// ===== execute_batch =====

#[test]
fn execute_batch_collects_errors_as_responses() {
    let e = executor();
    admin(&e, |e| {
        let mut ok = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "tx".into(),
            data: json!({"id": 1}),
            ..Default::default()
        };
        ok.via = HashMap::new();
        let mut bad = insert_req(99);
        bad.table = "ghost".into(); // 未知表 → execute Err → 转错误响应
        let out = e.execute_batch(&[ok, bad]);
        assert_eq!(out.len(), 2, "逐条出响应，错误也是响应项");
        assert!(
            out.iter().any(|r| r.status == "success"),
            "合法项成功"
        );
        assert!(
            out.iter().any(|r| r.status == "error" && r.error.is_some()),
            "错误项转错误响应不 panic"
        );
        // 错误响应回显原 operation/table（失败项是 ghost 表请求）
        let err_resp = out.iter().find(|r| r.status == "error").unwrap();
        assert_eq!(err_resp.table, "ghost");
    })
}

// ===== execute_batch_transaction（F4 单分片） =====

fn batch(ops: Vec<DsqpRequest>) -> DsqpBatchTransaction {
    DsqpBatchTransaction {
        operations: ops,
        isolation_level: None,
        timeout_ms: None,
    }
}

fn insert_req(id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "tx".into(),
        data: json!({"id": id}),
        ..Default::default()
    }
}

#[test]
fn batch_txn_all_success_commits_atomically() {
    let e = executor();
    admin(&e, |e| {
        let out = e
            .execute_batch_transaction(&batch(vec![insert_req(1), insert_req(2)]))
            .expect("全成功");
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|r| r.status == "success"));
        let scan = e.storage.scan("tx").unwrap();
        assert_eq!(scan.len(), 2, "两行都落盘");
        // 表写锁已释放：后续 autocommit 写同表立即成功（不卡 TABLE_LOCK_TIMEOUT）
        let mut follow = insert_req(3);
        follow.via = HashMap::new();
        e.execute(&follow).expect("批量事务后同表写必须立即可行（锁已释放）");
        // TTL 时间表无批量事务残留
        assert!(
            !e.txn_start_times()
                .read()
                .unwrap()
                .keys()
                .any(|k| k.starts_with("txn_batch_")),
            "结束后清理 start_times"
        );
    })
}

#[test]
fn batch_txn_mid_batch_error_rolls_back_earlier_writes() {
    let e = executor();
    admin(&e, |e| {
        // 第 2 条主键重复（与前一条同 id）→ 首错即断
        let out = e.execute_batch_transaction(&batch(vec![
            insert_req(1),
            insert_req(1), // PK 重复 → Err / 错误响应
        ]));
        let aborted = match &out {
            Err(_) => true,
            Ok(rs) => !rs.is_empty() && rs.iter().all(|r| r.status == "error"),
        };
        assert!(aborted, "首错即断（Err 或错误响应形态），got: {out:?}");
        let scan = e.storage.scan("tx").unwrap();
        assert!(
            scan.is_empty(),
            "第一批成功写入必须被回滚（原子性），got {} 行",
            scan.len()
        );
    })
}

#[test]
fn batch_txn_rejects_txn_management_ops() {
    let e = executor();
    admin(&e, |e| {
        for op in [DsqpOperation::Begin, DsqpOperation::Commit, DsqpOperation::Rollback] {
            let req = DsqpRequest {
                operation: op.clone(),
                table: "tx".into(),
                ..Default::default()
            };
            let err = e
                .execute_batch_transaction(&batch(vec![req]))
                .expect_err("事务管理 op 必须拒绝");
            let s = err.to_string();
            assert!(
                s.contains("must not contain Begin/Commit/Rollback"),
                "op {op:?}: {s}"
            );
        }
        // 拒绝路径也必须清理：无数据落盘
        assert!(e.storage.scan("tx").unwrap().is_empty());
    })
}

#[test]
fn batch_txn_unknown_table_err_propagates_and_rolls_back() {
    let e = executor();
    admin(&e, |e| {
        let mut ghost = insert_req(1);
        ghost.table = "ghost".into();
        let mut good = insert_req(9);
        good.table = "tx".into();
        // ghost 在前触发 Err 分支；先执行 good 验证 Err 时回滚
        let out = e.execute_batch_transaction(&batch(vec![good, ghost]));
        assert!(out.is_err(), "Err 直接传播（区别于 resp.error 形态）");
        assert!(
            e.storage.scan("tx").unwrap().is_empty(),
            "Err 分支同样回滚已写入"
        );
    })
}

// ===== plan61 P1.1：wait-for 死锁检测 =====

#[test]
fn deadlock_cross_lock_detected_immediately() {
    let e = executor();
    let e = Arc::new(e);
    admin(&e, |e| {
        // A 持 t1、B 持 t2（显式事务锁跨语句持有的经典死锁布局）——
        // 两线程真实并发：顺序单线程无法构造互等边。
        e.acquire_write_lock("t1", Some("txnA")).expect("A 获 t1");
        e.acquire_write_lock("t2", Some("txnB")).expect("B 获 t2");
    });
    let e2 = Arc::clone(&e);
    let e3 = Arc::clone(&e);
    let a_done = std::sync::Arc::new(std::sync::Barrier::new(2));
    let b_done = std::sync::Arc::clone(&a_done);
    // A 申请 t2（等 B）、B 申请 t1（等 A）——交叉即环
    let ta = std::thread::spawn(move || {
        admin(&e2, |e| {
            a_done.wait();
            e.acquire_write_lock("t2", Some("txnA"))
                .err()
                .map(|e| e.to_string())
        })
    });
    let tb = std::thread::spawn(move || {
        admin(&e3, |e| {
            b_done.wait();
            // 略迟于 A 起步保证 A 的等待边先落表（环检测从 B 侧发起）
            std::thread::sleep(std::time::Duration::from_millis(20));
            e.acquire_write_lock("t1", Some("txnB"))
                .err()
                .map(|e| e.to_string())
        })
    });
    let ea = ta.join().unwrap();
    let eb = tb.join().unwrap();
    // 至少一方（通常两方都）拿到死锁错误——判定的是环的存在
    let detected = [ea.as_deref(), eb.as_deref()]
        .iter()
        .any(|m| m.is_some_and(|m| m.contains("deadlock detected")));
    assert!(detected, "交叉持锁必须判死锁（A={ea:?} B={eb:?}）");
    admin(&e, |e| {
        e.release_all_write_locks("txnA");
        e.release_all_write_locks("txnB");
    })
}

#[test]
fn deadlock_false_positive_free_when_holder_not_waiting() {
    let e = executor();
    admin(&e, |e| {
        // A 持 t1 但**不在等任何表**——B 申请 t1 只是普通排队，不是死锁。
        e.acquire_write_lock("t1", Some("txnA")).expect("A 获 t1");
        // 直接调内部检测：waiter=txnB 等 t1（holder=txnA，A 无等待边）⇒ 无环
        e.wait_for.insert("txnB".into(), "t1".into());
        assert!(
            e.check_wait_cycle("txnB").is_none(),
            "holder 不在等待 ⇒ 无环（排队非死锁）"
        );
        e.wait_for.remove("txnB");
        e.release_all_write_locks("txnA");
    })
}
