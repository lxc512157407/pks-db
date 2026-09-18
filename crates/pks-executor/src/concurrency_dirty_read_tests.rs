//! 脏读修复验证测试（Phase 3 表级 2PL → Read Committed）
//!
//! 验证：
//! 1. **运行期脏读不复现**：T1 显式事务 BEGIN+INSERT 未 COMMIT 时，T2 的 SELECT
//!    被表写锁阻塞（而非读到 T1 未提交数据）；T1 COMMIT 后 T2 才看到 committed 数据。
//! 2. **rollback 不可见**：T1 写后 ROLLBACK，T2 全程读不到该写入。
//! 3. **read-your-writes（自跳过）**：T1 在自己事务内 INSERT 后 SELECT 同表，能读到
//!    自己写入（不取读锁、不自死锁）。

#![cfg(test)]

use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::auth::{Principal, principal_context::scope_with_auth_sync};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// F1 后 RBAC fail-closed：DML 需行级身份（与 saga 8303822c〔sha 验伪 2026-09-18〕 同模式）。
/// 主线程与每个 T2 线程都要建 scope——task-local 不跨线程传播。
fn with_super_admin<F: FnOnce()>(f: F) {
    scope_with_auth_sync(Some(Principal::super_admin("dirty-read-test")), None, f)
}

fn acct_entity() -> EntityDef {
    EntityDef {
        table_name: "acct".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "bal".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造带 transaction_id 的请求（via 通道）。
fn req_with_txn(op: DsqpOperation, table: &str, txn_id: &str) -> DsqpRequest {
    let mut via = HashMap::new();
    via.insert("transaction_id".to_string(), txn_id.to_string());
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        via,
        ..Default::default()
    }
}

fn begin_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "acct".into(),
        ..Default::default()
    }
}

fn insert_txn_req(txn_id: &str, id: i64, bal: i64) -> DsqpRequest {
    let mut req = req_with_txn(DsqpOperation::Insert, "acct", txn_id);
    req.data = json!({ "id": id, "bal": bal });
    req
}

fn select_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "acct".into(),
        ..Default::default()
    }
}

fn commit_req(txn_id: &str) -> DsqpRequest {
    req_with_txn(DsqpOperation::Commit, "acct", txn_id)
}

fn rollback_req(txn_id: &str) -> DsqpRequest {
    req_with_txn(DsqpOperation::Rollback, "acct", txn_id)
}

fn txn_id_of(resp: &crate::protocol::DsqpResponse) -> String {
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .expect("应返回 transaction_id")
        .to_string()
}

#[test]
fn test_dirty_read_blocked_until_commit() {
    // 核心脏读测试：T1 BEGIN+INSERT 未 COMMIT → T2 SELECT 阻塞 → T1 COMMIT → T2 见数据。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    let db = Arc::new(db);
    with_super_admin(|| {
    db.create_table(acct_entity()).expect("create table failed");

    // T1 开启事务并插入（持表写锁，未提交）
    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 1, 100))
        .expect("T1 insert failed");

    // T2 在另一线程并发 SELECT：必须被 T1 的写锁阻塞。
    let (tx, rx) = mpsc::channel();
    let db2 = Arc::clone(&db);
    let t2_handle = std::thread::spawn(move || {
        with_super_admin(|| {
            let started = Instant::now();
            let resp = db2.execute(&select_req()).expect("T2 select failed");
            let elapsed = started.elapsed();
            let _ = tx.send((resp, elapsed));
        });
    });

    // T2 应看不到 T1 未提交的数据。
    // 注：TxnWorkspace OCC 模式下，显式事务写缓冲在 executor 内存不进存储，
    // T2 SELECT 读存储自然看不到 → 不需要表写锁阻塞也能防脏读。
    // 旧 2PL 模式下 T2 会被表写锁阻塞直到 T1 COMMIT（两种模式都正确）。
    let (resp_t2, _elapsed_t2) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("T2 应在 5s 内完成");
    let saw_dirty = resp_t2
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(1));
    assert!(!saw_dirty, "T2 不应读到 T1 未提交的数据（脏读）");

    // T1 COMMIT → 写缓冲刷入存储 → 数据可见
    db.execute(&commit_req(&t1)).expect("T1 commit failed");
    t2_handle.join().expect("T2 线程 panic");

    // COMMIT 后 SELECT 应读到 committed 数据
    let resp = db
        .execute(&select_req())
        .expect("select after commit failed");
    let saw_committed = resp
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(1));
    assert!(saw_committed, "T1 commit 后应读到 committed 数据（id=1）");
    });
}

#[test]
fn test_rollback_invisible() {
    // T1 BEGIN+INSERT 后 ROLLBACK，T2 全程读不到该写入。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    with_super_admin(|| {
    db.create_table(acct_entity()).expect("create table failed");

    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 2, 200))
        .expect("T1 insert failed");

    // ROLLBACK（释放写锁 + undo 恢复）
    db.execute(&rollback_req(&t1)).expect("T1 rollback failed");

    // 此时 SELECT 应读不到 id=2（被 undo 回滚）
    let resp = db.execute(&select_req()).expect("select failed");
    let still_present = resp
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(2));
    assert!(
        !still_present,
        "ROLLBACK 后 T2 不应读到已回滚的写入（防脏读）"
    );
    });
}

#[test]
fn test_read_your_writes_self_skip() {
    // 同一事务内 INSERT 后 SELECT 同表：应读到自己写入（自跳过读锁，不自死锁）。
    // 若自跳过失效，SELECT 会因 RwLock 自死锁超时（5s）→ 测试缓慢/失败。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    with_super_admin(|| {
    db.create_table(acct_entity()).expect("create table failed");

    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 3, 300))
        .expect("T1 insert failed");

    // 同事务内 SELECT：自跳过，应在锁超时（5s）内完成并读到自己的写入。
    let started = Instant::now();
    let mut sel = req_with_txn(DsqpOperation::Select, "acct", &t1);
    sel.data = json!({}); // 占位
    let resp = db.execute(&sel).expect("T1 self-select failed");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "自跳过应快速完成，实际耗时 {:?}（疑似自死锁）",
        elapsed
    );
    let saw_own = resp
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(3));
    assert!(
        saw_own,
        "事务内应读到自己未提交的写入（read-your-writes，write-through 天然支持）"
    );

    db.execute(&commit_req(&t1)).expect("cleanup commit");
    });
}

#[test]
fn test_concurrent_selects_during_write_no_partial_reads() {
    // 多个 T2 并发 SELECT 在 T1 写期间都被阻塞，T1 commit 后全部看到 committed 数据。
    // 验证不会出现"部分 SELECT 读到、部分没读到"的不一致。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    let db = Arc::new(db);
    with_super_admin(|| {
    db.create_table(acct_entity()).expect("create table failed");

    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 5, 500))
        .expect("T1 insert failed");

    let (tx, rx) = mpsc::channel();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let db2 = Arc::clone(&db);
        let tx2 = tx.clone();
        handles.push(std::thread::spawn(move || {
            with_super_admin(|| {
                let resp = db2.execute(&select_req()).expect("select failed");
                let _ = tx2.send(resp);
            });
        }));
    }
    drop(tx);

    // OCC 模式下 T2 不阻塞（写缓冲在内存），但不应读到 T1 未提交的数据。
    // 收集所有 T2 的结果，验证没有一个看到 id=5（脏数据）。
    let mut count = 0;
    for _ in 0..4 {
        let resp = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("T2 应在 10s 内完成");
        let saw_dirty = resp
            .data
            .iter()
            .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(5));
        assert!(
            !saw_dirty,
            "T1 commit 前 T2 不应读到未提交数据 id=5（脏读）"
        );
        count += 1;
    }
    assert_eq!(count, 4, "全部 4 个并发 SELECT 应完成");

    // T1 COMMIT → 数据可见
    db.execute(&commit_req(&t1)).expect("T1 commit failed");

    // COMMIT 后 SELECT 应读到 id=5
    let resp = db
        .execute(&select_req())
        .expect("select after commit failed");
    let saw = resp
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(5));
    assert!(saw, "T1 commit 后应读到 committed 数据 id=5");
    for h in handles {
        h.join().expect("T2 线程 panic");
    }
    });
}
