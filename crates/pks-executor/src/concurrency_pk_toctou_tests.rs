//! PK 插入 TOCTOU 修复验证测试（Phase 1）
//!
//! 验证并发插入相同主键时，恰有一个成功、其余返回 ValidationError，且存储中
//! 该主键仅有一份数据（无 last-write-wins 静默覆盖）。
//!
//! 背景：修复前 `execute_insert` 的 PK 存在性检查（check）与批量写入（write）
//! 之间无锁，并发请求可同时通过 check 后各自写入，存储覆盖语义导致静默数据丢失。
//! 修复后两者纳入 per-table 写锁临界区，check-then-write 原子化。

#![cfg(test)]

use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksError;
use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::auth::{Principal, principal_context::scope_with_auth_sync};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// F1 后 RBAC fail-closed：DML 需行级身份（与 saga 8303822c〔sha 验伪 2026-09-18〕 同模式）。
/// 主线程与每个并发插入线程都要建 scope——task-local 不跨线程传播。
fn with_super_admin<F: FnOnce()>(f: F) {
    scope_with_auth_sync(Some(Principal::super_admin("pk-toctou-test")), None, f)
}

fn pk_entity() -> EntityDef {
    EntityDef {
        table_name: "pk_test".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn insert_req(id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "pk_test".into(),
        data: json!({ "id": id }),
        ..Default::default()
    }
}

#[test]
fn test_pk_toctou_concurrent_same_pk_only_one_wins() {
    // 全局序列化锁：与 engine_tests 一致，避免共享注册表干扰（本测试关注并发写隔离）
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    let db = Arc::new(db);
    with_super_admin(|| {
    db.create_table(pk_entity()).expect("create table failed");

    const N: usize = 16;
    const PK: i64 = 42;
    let success = Arc::new(AtomicUsize::new(0));
    let dup_err = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::with_capacity(N);
    for _ in 0..N {
        let db = Arc::clone(&db);
        let success = Arc::clone(&success);
        let dup_err = Arc::clone(&dup_err);
        handles.push(std::thread::spawn(move || {
            with_super_admin(|| match db.execute(&insert_req(PK)) {
                Ok(resp) => {
                    // 修复前可能多个请求都"成功"（静默覆盖），修复后只应有 1 个
                    assert!(
                        resp.error.is_none(),
                        "成功响应不应带 error，得到: {:?}",
                        resp.error
                    );
                    success.fetch_add(1, Ordering::SeqCst);
                }
                Err(PksError::DuplicateKey(msg)) => {
                    assert!(
                        msg.contains("Duplicate primary key"),
                        "期望 Duplicate primary key 错误，得到: {}",
                        msg
                    );
                    dup_err.fetch_add(1, Ordering::SeqCst);
                }
                Err(e) => panic!("非预期错误类型: {:?}", e),
            })
        }));
    }
    for h in handles {
        h.join().expect("thread panicked");
    }

    // 核心断言：恰有 1 个成功，N-1 个收到 Duplicate primary key 错误
    assert_eq!(
        success.load(Ordering::SeqCst),
        1,
        "并发插入相同主键应恰有 1 个成功（修复前可能 >1 个静默覆盖）"
    );
    assert_eq!(
        dup_err.load(Ordering::SeqCst),
        N - 1,
        "其余请求应收到 Duplicate primary key 错误"
    );

    // 存储一致性：该主键仅一份数据
    let rows = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "pk_test".into(),
            ..Default::default()
        })
        .expect("select failed");
    assert_eq!(rows.data.len(), 1, "存储中该主键应仅 1 行（无重复/覆盖）");
    });
}

#[test]
fn test_pk_toctou_distinct_pks_all_succeed() {
    // 回归保护：并发插入不同主键应全部成功（锁不误伤不冲突主键）
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    let db = Arc::new(db);
    with_super_admin(|| {
    db.create_table(pk_entity()).expect("create table failed");

    const N: usize = 8;
    let success = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::with_capacity(N);
    for i in 0..N {
        let db = Arc::clone(&db);
        let success = Arc::clone(&success);
        let pk = 1000 + i as i64;
        handles.push(std::thread::spawn(move || {
            with_super_admin(|| {
                if db.execute(&insert_req(pk)).is_ok() {
                    success.fetch_add(1, Ordering::SeqCst);
                }
            });
        }));
    }
    for h in handles {
        h.join().expect("thread panicked");
    }
    assert_eq!(
        success.load(Ordering::SeqCst),
        N,
        "不同主键的并发插入应全部成功"
    );
    });
}

#[test]
fn test_pk_toctou_sequential_duplicate_rejected() {
    // 基线：串行重复插入同一主键，第二次应被拒（非并发，验证锁未破坏基本语义）
    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = TEST_LOCK.lock();

    let db = PksDb::open_memory().expect("open_memory failed");
    with_super_admin(|| {
    db.create_table(pk_entity()).expect("create table failed");

    db.execute(&insert_req(7)).expect("first insert ok");
    let err = db.execute(&insert_req(7)).unwrap_err();
    match err {
        PksError::DuplicateKey(msg) => assert!(msg.contains("Duplicate primary key")),
        e => panic!("期望 DuplicateKey，得到 {:?}", e),
    }
    });
}
