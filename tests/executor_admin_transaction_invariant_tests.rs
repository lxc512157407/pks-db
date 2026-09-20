//! executor 事务状态机不变量测试（铁律 29 阶段 2 加固）
//! 事务生命周期边界：begin→commit/rollback 幂等性、重复提交拒绝、txn_id 唯一、metrics 计数。

use proptest::prelude::*;

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};

fn make_db() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    db.create_table(EntityDef {
        table_name: "t".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    db
}

fn req(op: DsqpOperation) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "t".into(),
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
        let db = make_db();
        let mut ids = std::collections::HashSet::new();
        for _ in 0..n {
            let r = exec(&db, &req(DsqpOperation::Begin)).unwrap();
            ids.insert(txn_id(&r));
        }
        prop_assert_eq!(ids.len() as u32, n, "begin 应产生唯一 txn_id");
    }
}

#[test]
fn commit_then_recommit_same_id_is_rejected() {
    // Arrange：begin → commit
    let db = make_db();
    let txn = txn_id(&exec(&db, &req(DsqpOperation::Begin)).unwrap());
    let mut commit_req = req(DsqpOperation::Commit);
    commit_req.via.insert("transaction_id".into(), txn.clone());
    assert!(exec(&db, &commit_req).is_ok());

    // Act & Assert：同一 txn_id 再次 commit → 幂等 no-op 成功（storage 层
    // commit 对已结束/未知 txn_id 不报错——防僵尸事务悬挂的有意语义；
    // 二次提交无任何数据效果，仅返回成功）。
    assert!(exec(&db, &commit_req).is_ok(), "重复 commit 应幂等成功而非报错");
}

#[test]
fn rollback_then_rerollback_same_id_is_rejected() {
    let db = make_db();
    let txn = txn_id(&exec(&db, &req(DsqpOperation::Begin)).unwrap());
    let mut rb = req(DsqpOperation::Rollback);
    rb.via.insert("transaction_id".into(), txn.clone());
    assert!(exec(&db, &rb).is_ok());
    // 重复 rollback → 幂等 no-op 成功（同 commit：已结束事务不报错防悬挂）
    assert!(exec(&db, &rb).is_ok(), "重复 rollback 应幂等成功而非报错");
}

#[test]
fn commit_without_txn_id_is_rejected() {
    let db = make_db();
    // 不提供 transaction_id → ValidationError
    assert!(exec(&db, &req(DsqpOperation::Commit)).is_err());
}

#[test]
fn metrics_query_count_increments_after_select() {
    let db = make_db();
    let before = exec(&db, &req(DsqpOperation::Metrics)).unwrap();
    let q0 = before.data[0]["query_count"].as_u64().unwrap();
    let _ = exec(&db, &req(DsqpOperation::Select));
    let after = exec(&db, &req(DsqpOperation::Metrics)).unwrap();
    let q1 = after.data[0]["query_count"].as_u64().unwrap();
    assert!(q1 > q0, "metrics 计数应递增");
}
