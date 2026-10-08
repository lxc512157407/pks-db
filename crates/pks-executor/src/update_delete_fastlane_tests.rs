//! plan53 §2.2 快车道 UPDATE/DELETE 接线契约（2026-10-08）。
//!
//! 与锁层单测（table_lock_fastlane_tests，测锁原语）、router e2e
//! （pks-datafusion fastlane_e2e_regression，测 SQL 全链路）互补：本文件测
//! execute_update/execute_delete 的**预扫描接线**——WHERE 命中 key 集作
//! 快车道准入集合。
//!
//! 契约：
//! 1. T1 持表写锁（UPDATE key=1）未提交时，T2 更新同表**不同 key** 不排队
//!    （快车道命中，限时内完成；接线缺失/写集提取失败时退化为旧语义 5s 超时）；
//! 2. T2 更新与 T1 **交集**的 key → 排队等待（T1 释放前不得完成）；
//! 3. DELETE 面同契约（主键点查 + 非主键过滤 scan_filtered 两条扫描路径）。
//!
//! 事务控制走 DsqpOperation::Begin/Commit/Rollback（via.transaction_id）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn executor() -> DsqpExecutor {
    let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = crate::entity::EntityDef {
        table_name: "ud".into(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "v".into(),
                field_type: crate::entity::FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("ud".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    for i in 1..=5i64 {
        let _ = e.storage.replace_binary(
            "ud",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::I64(i * 10),
            ],
        );
    }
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

fn via_of(txn: &str) -> HashMap<String, String> {
    HashMap::from([("transaction_id".to_string(), txn.to_string())])
}

fn begin(e: &DsqpExecutor) -> String {
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "ud".into(),
        ..Default::default()
    };
    let resp = e.execute(&req).expect("begin");
    resp.data
        .first()
        .and_then(|d| d.get("transaction_id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn end_txn(e: &DsqpExecutor, op: DsqpOperation, txn: &str) {
    let req = DsqpRequest {
        operation: op,
        table: "ud".into(),
        via: via_of(txn),
        ..Default::default()
    };
    let _ = e.execute(&req).expect("txn end");
}

fn upd(txn: &str, id: i64, v: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: "ud".into(),
        via: via_of(txn),
        data: json!({"v": v}),
        filters: HashMap::from([("id".to_string(), json!(id))]),
        ..Default::default()
    }
}

fn del_by_pk(txn: &str, id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "ud".into(),
        via: via_of(txn),
        filters: HashMap::from([("id".to_string(), json!(id))]),
        ..Default::default()
    }
}

fn del_by_filter(txn: &str, field: &str, value: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "ud".into(),
        via: via_of(txn),
        filters: HashMap::from([(field.to_string(), value)]),
        ..Default::default()
    }
}

fn row_field_value(e: &DsqpExecutor, key: i64, field: &str) -> Option<Value> {
    let row = e.storage.get("ud", key).ok().flatten()?;
    row.field_names
        .iter()
        .zip(row.values.iter())
        .find(|(n, _)| n.as_str() == field)
        .map(|(_, v)| v.to_json_value())
}

#[test]
fn update_disjoint_keys_fastlane() {
    let e = executor();
    as_admin(&e, |e| {
        // T1：BEGIN + UPDATE id=1（写集 {1}，持锁到 COMMIT）
        let t1 = begin(e);
        let r1 = e.execute(&upd(&t1, 1, 11)).expect("t1 update 语句");
        assert!(r1.error.is_none(), "{:?}", r1.error);
        // T2：独立事务 UPDATE 不同 key=2。
        // 旧语义：表锁排队 → 5s 超时 Err；快车道：无交集 → 立即完成。
        let t2 = begin(e);
        let started = Instant::now();
        let r2 = e.execute(&upd(&t2, 2, 22)).expect("t2 update 不得 5s 超时（快车道）");
        assert!(r2.error.is_none(), "{:?}", r2.error);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "T2 应即时完成（快车道命中），实测 {elapsed:?}"
        );
        end_txn(e, DsqpOperation::Commit, &t1);
        end_txn(e, DsqpOperation::Commit, &t2);
        // 两事务各自更新落库（快车道不丢写）
        assert_eq!(row_field_value(e, 1, "v"), Some(json!(11)), "T1 的更新落库");
        assert_eq!(row_field_value(e, 2, "v"), Some(json!(22)), "T2 的更新落库");
    });
}

#[test]
fn update_intersecting_keys_serialize_until_release() {
    let e = Arc::new(executor());
    let t1 = as_admin(&e, |e| {
        let t = begin(e);
        let r = e.execute(&upd(&t, 1, 11)).expect("t1 update");
        assert!(r.error.is_none(), "{:?}", r.error);
        t
    });
    let t2 = as_admin(&e, |e| begin(e));
    // T2 更新**同一 key**：必须排队等 T1 释放（预扫描 {1} ∩ T1 准入 {1} ≠ ∅）。
    let e2 = Arc::clone(&e);
    let t2c = t2.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(());
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || e2.execute(&upd(&t2c, 1, 111)),
        )
    });
    rx.recv_timeout(Duration::from_secs(5)).expect("t2 线程启动");
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !handle.is_finished(),
        "与持锁事务交集 key 的 UPDATE 必须排队——T1 未释放不得完成"
    );
    // 释放 T1（回滚）→ T2 应立即被唤醒获取并完成
    as_admin(&e, |e| end_txn(e, DsqpOperation::Rollback, &t1));
    let r2 = handle.join().expect("t2 join").expect("t2 获取后完成");
    assert!(r2.error.is_none(), "{:?}", r2.error);
    as_admin(&e, |e| end_txn(e, DsqpOperation::Commit, &t2));
}

#[test]
fn delete_disjoint_keys_fastlane() {
    let e = executor();
    as_admin(&e, |e| {
        let t1 = begin(e);
        let r1 = e.execute(&del_by_pk(&t1, 1)).expect("t1 delete");
        assert!(r1.error.is_none(), "{:?}", r1.error);
        let t2 = begin(e);
        let started = Instant::now();
        let r2 = e.execute(&del_by_pk(&t2, 2)).expect("t2 delete 不得 5s 超时（快车道）");
        assert!(r2.error.is_none(), "{:?}", r2.error);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "T2 应即时完成（快车道命中），实测 {elapsed:?}"
        );
        end_txn(e, DsqpOperation::Commit, &t1);
        end_txn(e, DsqpOperation::Commit, &t2);
        assert_eq!(e.storage.scan("ud").unwrap().len(), 3, "删 1、2 后剩 3 行");
        assert!(row_field_value(e, 3, "v").is_some(), "未命中行不受影响");
    });
}

#[test]
fn delete_by_non_pk_filter_fastlane() {
    // 非主键过滤走 scan_filtered 通道（预扫描另一分支）：
    // rows v = i*10 → v=20 命中 key 2，v=50 命中 key 5，无交集 → 快车道。
    let e = executor();
    as_admin(&e, |e| {
        let t1 = begin(e);
        let r1 = e
            .execute(&del_by_filter(&t1, "v", json!(20)))
            .expect("t1 delete by v=20");
        assert!(r1.error.is_none(), "{:?}", r1.error);
        let t2 = begin(e);
        let started = Instant::now();
        let r2 = e
            .execute(&del_by_filter(&t2, "v", json!(50)))
            .expect("t2 delete by v=50 不得 5s 超时");
        assert!(r2.error.is_none(), "{:?}", r2.error);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "非主键过滤的预扫描（scan_filtered）同样接快车道，实测 {elapsed:?}"
        );
        end_txn(e, DsqpOperation::Commit, &t1);
        end_txn(e, DsqpOperation::Commit, &t2);
        assert_eq!(e.storage.scan("ud").unwrap().len(), 3, "删 key 2、5 后剩 3 行");
    });
}

fn ins(txn: &str, id: i64, v: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ud".into(),
        via: via_of(txn),
        data: json!({"id": id, "v": v}),
        ..Default::default()
    }
}

#[test]
fn same_txn_second_statement_new_key_is_arbitrated() {
    // plan53 §2.2 收尾（key 集累积）：同事务第二语句写**新 key** 必须过
    // 累积仲裁——旧语义重入短路不仲裁，T2 快车道 {2} 存活时 T1 插 key=2
    // 直过 → ensure_pk_unique 各自读存储互不可见 → 重复主键落库。
    // 现契约：T1 第二语句阻塞至 T2 释放；T2 回滚后 T1 完成、key 2 恰一行。
    let e = Arc::new(executor());
    // T1：BEGIN + insert key=1（登记 {1}）——先删 seed 行避免干扰
    as_admin(&e, |e| {
        for k in 1..=5i64 {
            let _ = e.storage.delete_with_txn("ud", k, None);
        }
    });
    let t1 = as_admin(&e, |e| {
        let t = begin(e);
        let r = e.execute(&ins(&t, 1, 10)).expect("t1 insert 1");
        assert!(r.error.is_none(), "{:?}", r.error);
        t
    });
    // T2（独立事务）：insert key=2 → 与 {1} 无交集，快车道并行（合法）
    let t2 = as_admin(&e, |e| {
        let t = begin(e);
        let r = e.execute(&ins(&t, 2, 20)).expect("t2 insert 2 快车道");
        assert!(r.error.is_none(), "{:?}", r.error);
        t
    });
    // T1 第二语句写 key=2：与 T2 的 {2} 交集 → 阻塞至 T2 释放
    let e2 = Arc::clone(&e);
    let t1c = t1.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(());
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || e2.execute(&ins(&t1c, 2, 22)),
        )
    });
    rx.recv_timeout(Duration::from_secs(5)).expect("t1 线程启动");
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !handle.is_finished(),
        "同事务第二语句的新 key 未过累积仲裁就会与快车道持有者撞键——必须排队"
    );
    // T2 回滚释放 {2} → T1 第二语句完成
    as_admin(&e, |e| end_txn(e, DsqpOperation::Rollback, &t2));
    let r = handle.join().expect("t1 join").expect("释放后完成");
    assert!(r.error.is_none(), "{:?}", r.error);
    as_admin(&e, |e| end_txn(e, DsqpOperation::Commit, &t1));
    // key 2 恰一行（无重复主键）
    let rows = as_admin(&e, |e| e.storage.scan("ud").unwrap());
    let count2 = rows.iter().filter(|r| r.key == 2).count();
    assert_eq!(count2, 1, "key=2 恰一行——重复 PK 漏检已封堵");
}
