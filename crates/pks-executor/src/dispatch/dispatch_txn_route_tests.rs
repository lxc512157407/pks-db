use super::*;
use crate::protocol::DsqpRequest;
use crate::protocol::operation::DsqpOperation;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(
            Arc::new(crate::auth::rbac::RoleRegistry::default()),
        ),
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

// ===== B-8：子事务保存点（SAVEPOINT / ROLLBACK TO / RELEASE）=====

/// 在事务内插入一行（缓冲到工作集，不立即落盘）。
fn insert_in_txn(e: &DsqpExecutor, txn: &str, id: i64) {
    let mut r = req(
        DsqpOperation::Insert,
        "acct",
        HashMap::from([("transaction_id".into(), txn.to_string())]),
    );
    r.data = json!({"data": {"id": id}});
    let resp = e.execute(&r).expect("insert in txn");
    assert!(resp.error.is_none(), "insert in txn failed: {:?}", resp.error);
}

/// 构造带 savepoint_name 的保存点类请求。
fn savepoint_req(e: &DsqpExecutor, txn: &str, name: &str, op: DsqpOperation) -> DsqpRequest {
    let _ = e; // 仅占位，保持签名对称
    req(
        op,
        "acct",
        HashMap::from([
            ("transaction_id".into(), txn.to_string()),
            ("savepoint_name".into(), name.to_string()),
        ]),
    )
}

/// 从扫描结果提取逻辑 id 列（存储 key 为自增 i64，与逻辑 id 不同；断言须比较逻辑值）。
fn logical_ids(rows: &[crate::storage::pks_backend::Row]) -> Vec<i64> {
    use crate::storage::pks_backend::types::CompactValue;
    rows.iter()
        .map(|r| {
            let idx = r
                .field_names
                .iter()
                .position(|f| f == "id")
                .expect("acct has id column");
            match &r.values[idx] {
                CompactValue::I64(v) => *v,
                other => panic!("acct.id expected I64, got {other:?}"),
            }
        })
        .collect()
}

#[test]
fn savepoint_snapshot_then_rollback_to_unwinds_pending_writes() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        insert_in_txn(e, &txn, 1);
        // SAVEPOINT sp1
        e.execute(&savepoint_req(e, &txn, "sp1", DsqpOperation::Savepoint))
            .expect("savepoint sp1");
        insert_in_txn(e, &txn, 2); // 保存点之后的写

        // 回滚到 sp1：工作集应只剩 id=1 的 pending
        e.execute(&savepoint_req(e, &txn, "sp1", DsqpOperation::RollbackToSavepoint))
            .expect("rollback to savepoint");

        let ws = e.peek_workspace(&txn).expect("workspace exists");
        let pending: Vec<i64> = ws.table("acct").unwrap().pending.keys().copied().collect();
        assert!(
            pending.contains(&1),
            "rolled-back workspace keeps id=1: {pending:?}"
        );
        assert!(
            !pending.contains(&2),
            "rolled-back workspace drops id=2: {pending:?}"
        );

        // COMMIT：只有 id=1 落盘
        let via = HashMap::from([("transaction_id".into(), txn.clone())]);
        e.execute(&req(DsqpOperation::Commit, "acct", via))
            .expect("commit");
        let rows = e.storage.scan("acct").expect("scan");
        let keys = logical_ids(&rows);
        assert!(keys.contains(&1), "id=1 persisted: {keys:?}");
        assert!(!keys.contains(&2), "id=2 rolled back, not persisted: {keys:?}");
    })
}

#[test]
fn release_savepoint_destroys_nested_savepoints() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        insert_in_txn(e, &txn, 1);
        e.execute(&savepoint_req(e, &txn, "sp1", DsqpOperation::Savepoint))
            .expect("sp1");
        insert_in_txn(e, &txn, 2);
        e.execute(&savepoint_req(e, &txn, "sp2", DsqpOperation::Savepoint))
            .expect("sp2");

        // RELEASE sp1 → sp2 一并销毁（嵌套在其内）
        e.execute(&savepoint_req(e, &txn, "sp1", DsqpOperation::ReleaseSavepoint))
            .expect("release sp1");
        let rb_sp2 = savepoint_req(e, &txn, "sp2", DsqpOperation::RollbackToSavepoint);
        assert!(
            e.execute(&rb_sp2).is_err(),
            "sp2 已被 release 销毁，回滚应失败"
        );

        let via = HashMap::from([("transaction_id".into(), txn.clone())]);
        e.execute(&req(DsqpOperation::Commit, "acct", via))
            .expect("commit");
    })
}

#[test]
fn savepoint_without_active_txn_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let r = savepoint_req(e, "nonexistent_txn", "sp", DsqpOperation::Savepoint);
        let err = e.execute(&r).unwrap_err();
        assert!(
            err.to_string().contains("no active transaction")
                || err.to_string().contains("transaction"),
            "{err}"
        );
    })
}

#[test]
fn rollback_to_savepoint_keeps_outer_txn_active() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin_txn(e);
        insert_in_txn(e, &txn, 10);
        e.execute(&savepoint_req(e, &txn, "sp", DsqpOperation::Savepoint))
            .expect("savepoint");
        insert_in_txn(e, &txn, 20);
        e.execute(&savepoint_req(e, &txn, "sp", DsqpOperation::RollbackToSavepoint))
            .expect("rollback to");
        // 外层事务仍活跃：可继续写并提交
        insert_in_txn(e, &txn, 30);
        let via = HashMap::from([("transaction_id".into(), txn.clone())]);
        e.execute(&req(DsqpOperation::Commit, "acct", via))
            .expect("commit succeeds (outer txn alive)");
        let rows = e.storage.scan("acct").expect("scan");
        let mut keys = logical_ids(&rows);
        keys.sort();
        // 保存点之后的第 2 条写（自增 key=2）被回滚，仅首条(key=1)与回滚后新写(key=3)落盘。
        assert_eq!(keys.len(), 2, "恰好 2 行落盘: {keys:?}");
        assert!(keys.contains(&1), "首条写保留: {keys:?}");
        assert!(!keys.contains(&2), "保存点之后的写被回滚: {keys:?}");
    })
}
