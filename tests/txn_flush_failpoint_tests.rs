//! plan41 §11.20：单机 DML 事务路径 failpoint 注入验证（txn_flush_workspace）。
//!
//! 验证 P2x 修复的失败路径清理契约（transaction.rs 注释里的承诺）：
//! - COMMIT 刷盘失败（阶段1 persist_writes 前）→ 显式 Err 返回
//! - 失败后必须完整清理：存储回滚 + 释放表写锁 + 失效缓存——后续同表写不卡锁
//! - 解注入后同表新事务正常提交（防"注入后卡死"）
//!
//! 跑法：cargo test --features sql-full,nemesis-faults --test txn_flush_failpoint_tests -- --test-threads=1
//! （fail::cfg 进程级全局注册表，必须串行）
#![cfg(all(feature = "sql-full", feature = "nemesis-faults"))]

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("failpoint-test")), None, || db.execute(req))
}

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    let entity = EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table");
    db
}

fn begin(db: &PksDb) -> String {
    let resp = exec_as_admin(db, &DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "t".into(),
        ..Default::default()
    }).expect("Begin");
    resp.data[0].get("transaction_id").and_then(|v| v.as_str()).expect("txn_id").to_string()
}

fn insert_in_txn(db: &PksDb, txn_id: &str, id: i64) {
    exec_as_admin(db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({ "id": id, "transaction_id": txn_id }),
        ..Default::default()
    }).expect("Insert in txn");
}

fn commit(db: &PksDb, txn_id: &str) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    exec_as_admin(db, &DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".into(),
        data: json!({ "transaction_id": txn_id }),
        ..Default::default()
    })
}

/// 注入下 COMMIT 必失败 + 失败后表写锁释放（新事务可继续，不卡 TABLE_LOCK_TIMEOUT）
#[test]
fn injected_commit_fails_and_lock_released() {
    let db = make_db();

    // 基线：无注入事务正常提交
    let txn0 = begin(&db);
    insert_in_txn(&db, &txn0, 1);
    commit(&db, &txn0).expect("baseline commit must succeed");

    // 注入：COMMIT 刷盘必失败
    fail::cfg("txn_flush_workspace", "return").unwrap();
    let txn1 = begin(&db);
    insert_in_txn(&db, &txn1, 2);
    let result = commit(&db, &txn1);
    fail::cfg("txn_flush_workspace", "off").unwrap();

    assert!(result.is_err(), "injected commit must fail explicitly");

    // P2x 契约：失败路径清理释放表写锁——同表新事务立即可写可提交
    let txn2 = begin(&db);
    insert_in_txn(&db, &txn2, 3);
    commit(&db, &txn2).expect("lock must be released after failed commit (P2x)");
}

/// 注入失败的数据不落库（读回只有成功事务的行）
#[test]
fn injected_commit_data_not_visible() {
    let db = make_db();

    let txn = begin(&db);
    insert_in_txn(&db, &txn, 100);

    fail::cfg("txn_flush_workspace", "return").unwrap();
    let _ = commit(&db, &txn);
    fail::cfg("txn_flush_workspace", "off").unwrap();

    // 注入失败的行不可见（阶段1之前注入，数据未落盘）
    let resp = exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".into(),
        ..Default::default()
    }).expect("select");
    let found = resp.data.iter().any(|row| row.get("id") == Some(&json!(100)));
    assert!(!found, "injected-away commit data must not be visible");
}

/// 解注入后行为完全回归基线
#[test]
fn after_off_baseline_restored() {
    let db = make_db();

    fail::cfg("txn_flush_workspace", "return").unwrap();
    let t1 = begin(&db);
    insert_in_txn(&db, &t1, 1);
    let _ = commit(&db, &t1);
    fail::cfg("txn_flush_workspace", "off").unwrap();

    let t2 = begin(&db);
    insert_in_txn(&db, &t2, 2);
    commit(&db, &t2).expect("after off, commits must succeed again");
}
