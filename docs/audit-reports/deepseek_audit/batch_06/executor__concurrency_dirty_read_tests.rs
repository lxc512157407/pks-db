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
use serde_json::json;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    db.create_table(acct_entity()).expect("create table failed");
    let db = Arc::new(db);

    // T1 开启事务并插入（持表写锁，未提交）
    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 1, 100))
        .expect("T1 insert failed");

    // T2 在另一线程并发 SELECT：必须被 T1 的写锁阻塞。
    let (tx, rx) = mpsc::channel();
    let db2 = Arc::clone(&db);
    let t2_handle = std::thread::spawn(move || {
        let started = Instant::now();
        let resp = db2.execute(&select_req()).expect("T2 select failed");
        let elapsed = started.elapsed();
        let _ = tx.send((resp, elapsed));
    });

    // T2 应被阻塞：在 300ms 内不应完成（写锁未释放）。
    // rx.recv_timeout 返回 Err(Timeout) 表示 T2 仍在阻塞中。
    match rx.recv_timeout(Duration::from_millis(300)) {
        Err(mpsc::RecvTimeoutError::Timeout) => { /* 期望：T2 被阻塞 */ }
        Ok((resp, elapsed)) => {
            // T2 提前完成：说明未被阻塞。若 T2 读到了 T1 未提交数据 → 脏读 bug。
            let saw_dirty = resp
                .data
                .iter()
                .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(1));
            panic!(
                "T2 在 T1 未提交时完成（elapsed={:?}，saw_dirty_data={}）—— 脏读未修复",
                elapsed, saw_dirty
            );
        }
        Err(e) => panic!("T2 线程通道错误: {:?}", e),
    }

    // T1 COMMIT → 释放表写锁 → T2 解除阻塞
    db.execute(&commit_req(&t1)).expect("T1 commit failed");

    // T2 现在应完成，且读到 committed 数据
    let (resp, _elapsed) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("T1 commit 后 T2 应完成");
    t2_handle.join().expect("T2 线程 panic");
    let saw_committed = resp
        .data
        .iter()
        .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(1));
    assert!(
        saw_committed,
        "T1 commit 后 T2 应读到 committed 数据（id=1）"
    );
}

#[test]
fn test_rollback_invisible() {
    // T1 BEGIN+INSERT 后 ROLLBACK，T2 全程读不到该写入。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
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
}

#[test]
fn test_read_your_writes_self_skip() {
    // 同一事务内 INSERT 后 SELECT 同表：应读到自己写入（自跳过读锁，不自死锁）。
    // 若自跳过失效，SELECT 会因 RwLock 自死锁超时（5s）→ 测试缓慢/失败。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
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
}

#[test]
fn test_concurrent_selects_during_write_no_partial_reads() {
    // 多个 T2 并发 SELECT 在 T1 写期间都被阻塞，T1 commit 后全部看到 committed 数据。
    // 验证不会出现"部分 SELECT 读到、部分没读到"的不一致。
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    db.create_table(acct_entity()).expect("create table failed");
    let db = Arc::new(db);

    let t1 = txn_id_of(&db.execute(&begin_req()).expect("begin failed"));
    db.execute(&insert_txn_req(&t1, 5, 500))
        .expect("T1 insert failed");

    let (tx, rx) = mpsc::channel();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let db2 = Arc::clone(&db);
        let tx2 = tx.clone();
        handles.push(std::thread::spawn(move || {
            let resp = db2.execute(&select_req()).expect("select failed");
            let _ = tx2.send(resp);
        }));
    }
    drop(tx);

    // 短暂确认所有 T2 被阻塞（200ms 内无完成）
    let early = rx.recv_timeout(Duration::from_millis(200));
    assert!(
        matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
        "T1 写期间 T2 应被阻塞，但已有提前完成: {:?}",
        early.is_ok()
    );

    // T1 COMMIT
    db.execute(&commit_req(&t1)).expect("T1 commit failed");

    // 4 个 T2 全部完成，且全部看到 id=5
    let mut count = 0;
    for _ in 0..4 {
        let resp = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("T2 应在 commit 后完成");
        let saw = resp
            .data
            .iter()
            .any(|r| r.get("id").and_then(|v| v.as_i64()) == Some(5));
        assert!(saw, "每个 T2 都应看到 committed 数据 id=5");
        count += 1;
    }
    assert_eq!(count, 4, "全部 4 个并发 SELECT 应完成");
    for h in handles {
        h.join().expect("T2 线程 panic");
    }
}
