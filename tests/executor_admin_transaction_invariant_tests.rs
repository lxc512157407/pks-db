//! executor 事务状态机不变量测试（铁律 29 阶段 2 加固）
//! 事务生命周期边界：begin→commit/rollback 幂等性、重复提交拒绝、txn_id 唯一、metrics 计数。

use proptest::prelude::*;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

fn make_db() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    db.create_table(EntityDef {
        table_name: "t".into(),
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
            let r = db.execute(&req(DsqpOperation::Begin)).unwrap();
            ids.insert(txn_id(&r));
        }
        prop_assert_eq!(ids.len() as u32, n, "begin 应产生唯一 txn_id");
    }
}

#[test]
fn commit_then_recommit_same_id_is_rejected() {
    // Arrange：begin → commit
    let db = make_db();
    let txn = txn_id(&db.execute(&req(DsqpOperation::Begin)).unwrap());
    let mut commit_req = req(DsqpOperation::Commit);
    commit_req.via.insert("transaction_id".into(), txn.clone());
    assert!(db.execute(&commit_req).is_ok());

    // Act & Assert：同一 txn_id 再次 commit → 拒绝（已提交/已释放）
    assert!(db.execute(&commit_req).is_err());
}

#[test]
fn rollback_then_rerollback_same_id_is_rejected() {
    let db = make_db();
    let txn = txn_id(&db.execute(&req(DsqpOperation::Begin)).unwrap());
    let mut rb = req(DsqpOperation::Rollback);
    rb.via.insert("transaction_id".into(), txn.clone());
    assert!(db.execute(&rb).is_ok());
    // 重复 rollback → 拒绝
    assert!(db.execute(&rb).is_err());
}

#[test]
fn commit_without_txn_id_is_rejected() {
    let db = make_db();
    // 不提供 transaction_id → ValidationError
    assert!(db.execute(&req(DsqpOperation::Commit)).is_err());
}

#[test]
fn metrics_query_count_increments_after_select() {
    let db = make_db();
    let before = db.execute(&req(DsqpOperation::Metrics)).unwrap();
    let q0 = before.data[0]["query_count"].as_u64().unwrap();
    let _ = db.execute(&req(DsqpOperation::Select));
    let after = db.execute(&req(DsqpOperation::Metrics)).unwrap();
    let q1 = after.data[0]["query_count"].as_u64().unwrap();
    assert!(q1 > q0, "metrics 计数应递增");
}
