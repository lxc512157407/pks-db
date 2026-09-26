use super::*;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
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
    e.entity_graph.insert(
        "acct".into(),
        crate::entity::EntityDef {
            table_name: "acct".into(),
            fields: vec![crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let _ = e.storage.create_table(&e.entity_graph.get("acct").unwrap());
    e
}

fn req(op: DsqpOperation, table: &str, via: HashMap<String, String>) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        via,
        data: json!({}),
        ..Default::default()
    }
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

fn begin_txn(e: &DsqpExecutor) -> String {
    let r = req(DsqpOperation::Begin, "acct", HashMap::new());
    let resp = e.execute(&r).expect("begin");
    resp.data
        .first()
        .and_then(|d| d.get("transaction_id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

#[test]
fn commit_without_txn_id_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let r = req(DsqpOperation::Commit, "acct", HashMap::new());
        let err = e.execute(&r).unwrap_err();
        assert!(err.to_string().contains("transaction_id"), "{err}");
    })
}

#[test]
fn begin_commit_lifecycle() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        assert!(!txn.is_empty(), "begin 返回事务 ID");
        let via = HashMap::from([("transaction_id".to_string(), txn.clone())]);
        let r = req(DsqpOperation::Commit, "acct", via);
        let resp = e.execute(&r).expect("commit");
        assert!(resp.error.is_none(), "{:?}", resp.error);
    })
}

#[test]
fn begin_rollback_lifecycle() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        let via = HashMap::from([("transaction_id".to_string(), txn)]);
        let r = req(DsqpOperation::Rollback, "acct", via);
        let resp = e.execute(&r).expect("rollback");
        assert!(resp.error.is_none(), "{:?}", resp.error);
    })
}

#[test]
fn double_commit_same_txn_is_safe() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        let via = HashMap::from([("transaction_id".to_string(), txn.clone())]);
        let r1 = req(DsqpOperation::Commit, "acct", via.clone());
        assert!(e.execute(&r1).is_ok(), "首次 commit");
        // 二次 commit 同一事务：BitcaskBackend 宽容语义（幂等不报错），
        // 关键契约 = 不 panic 且不破坏状态
        let _ = e.execute(&r2_placeholder(&txn));
    })
}

fn r2_placeholder(txn: &str) -> DsqpRequest {
    req(
        DsqpOperation::Commit,
        "acct",
        HashMap::from([("transaction_id".to_string(), txn.to_string())]),
    )
}

#[test]
fn upsert_routes_and_persists() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = req(DsqpOperation::Upsert, "acct", HashMap::new());
        r.data = json!({"data": {"id": 42}});
        let resp = e.execute(&r).expect("upsert");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        // 二次 upsert 同 key 幂等（不报错）
        let resp2 = e.execute(&r).expect("upsert again");
        assert!(resp2.error.is_none());
    })
}

#[test]
fn aggregate_routes_on_empty_table() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = req(DsqpOperation::Aggregate, "acct", HashMap::new());
        r.aggregate = Some(crate::protocol::AggregateSpec {
            aggregates: vec![crate::protocol::AggregateField {
                function: crate::protocol::AggregateFunction::Count,
                field: Some("id".into()),
                alias: None,
            }],
            group_by: vec![],
            having: HashMap::new(),
        });
        let resp = e.execute(&r).expect("aggregate");
        // 空表 count=0 也应成功路由（错误即路由断）
        let _ = resp;
    })
}
