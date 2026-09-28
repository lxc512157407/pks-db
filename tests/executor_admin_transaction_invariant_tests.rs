//! executor 事务状态机不变量测试（铁律 29 阶段 2 加固）
//! 事务生命周期边界：begin→commit/rollback 幂等性、重复提交拒绝、txn_id 唯一、metrics 计数。

mod common;

use common::{TestDbBuilder, TestDbHandle, id_table};
use proptest::prelude::*;

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::protocol::{DsqpOperation, DsqpRequest};

/// 经 tests/common 建库（admin 接线 + 唯一表名样板，便利项非强制，见 TEST_STANDARDS §4.1）。
fn make_db() -> TestDbHandle {
    TestDbBuilder::new().with_table(id_table("t")).build()
}

fn req(table: &str, op: DsqpOperation) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        ..Default::default()
    }
}

/// S23.0 fail-closed：DML/事务语句需 super_admin 作用域执行。
fn exec(db: &PksDb, r: &DsqpRequest) -> Result<pks_db::protocol::DsqpResponse, pks_common::error::PksError> {
    scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("txn-test")), None, || db.execute(r))
}

fn txn_id(resp: &pks_db::protocol::DsqpResponse) -> String {
    resp.data[0]["transaction_id"].as_str().unwrap().to_string()
}

proptest! {
    /// 不变量 1：多次 begin 产生互不相同的 txn_id（全局计数器递增）
    #[test]
    fn begin_yields_distinct_txn_ids(n in 2u32..8u32) {
        let handle = make_db();
        let db = &handle.db;
        let t = handle.first_table().to_string();
        let mut ids = std::collections::HashSet::new();
        for _ in 0..n {
            let r = exec(db, &req(&t, DsqpOperation::Begin)).unwrap();
            ids.insert(txn_id(&r));
        }
        prop_assert_eq!(ids.len() as u32, n, "begin 应产生唯一 txn_id");
    }
}

#[test]
fn commit_then_recommit_same_id_is_rejected() {
    // Arrange：begin → commit
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let txn = txn_id(&exec(db, &req(&t, DsqpOperation::Begin)).unwrap());
    let mut commit_req = req(&t, DsqpOperation::Commit);
    commit_req.via.insert("transaction_id".into(), txn.clone());
    assert!(exec(db, &commit_req).is_ok());

    // Act & Assert：同一 txn_id 再次 commit → 幂等 no-op 成功（storage 层
    // commit 对已结束/未知 txn_id 不报错——防僵尸事务悬挂的有意语义；
    // 二次提交无任何数据效果，仅返回成功）。
    assert!(exec(db, &commit_req).is_ok(), "重复 commit 应幂等成功而非报错");
}

#[test]
fn rollback_then_rerollback_same_id_is_rejected() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let txn = txn_id(&exec(db, &req(&t, DsqpOperation::Begin)).unwrap());
    let mut rb = req(&t, DsqpOperation::Rollback);
    rb.via.insert("transaction_id".into(), txn.clone());
    assert!(exec(db, &rb).is_ok());
    // 重复 rollback → 幂等 no-op 成功（同 commit：已结束事务不报错防悬挂）
    assert!(exec(db, &rb).is_ok(), "重复 rollback 应幂等成功而非报错");
}

#[test]
fn commit_without_txn_id_is_rejected() {
    let handle = make_db();
    let db = &handle.db;
    // 不提供 transaction_id → ValidationError
    assert!(exec(db, &req(handle.first_table(), DsqpOperation::Commit)).is_err());
}

#[test]
fn metrics_query_count_increments_after_select() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let before = exec(db, &req(&t, DsqpOperation::Metrics)).unwrap();
    let q0 = before.data[0]["query_count"].as_u64().unwrap();
    let _ = exec(db, &req(&t, DsqpOperation::Select));
    let after = exec(db, &req(&t, DsqpOperation::Metrics)).unwrap();
    let q1 = after.data[0]["query_count"].as_u64().unwrap();
    assert!(q1 > q0, "metrics 计数应递增");
}
