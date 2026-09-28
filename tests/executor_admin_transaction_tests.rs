//! executor 管理与事务集成测试（admin metrics / transaction，经 PksDb::execute 驱动）
//! 目标：executor/admin.rs (execute_metrics) /
//!       executor/transaction.rs (execute_begin/commit/rollback + 错误分支)

mod common;

use common::{TestDbBuilder, TestDbHandle, id_table};
use serde_json::json;

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::protocol::{DsqpOperation, DsqpRequest};

/// 经 tests/common 建库（admin 接线 + 唯一表名样板，便利项非强制，见 TEST_STANDARDS §4.1）。
fn make_db() -> TestDbHandle {
    TestDbBuilder::new().with_table(id_table("t")).build()
}

fn execute_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("admin-txn-test")), None, || {
        db.execute(req)
    })
}

fn req(table: &str, op: DsqpOperation) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        ..Default::default()
    }
}

// ---------------- executor/admin.rs ----------------

#[test]
fn execute_metrics_returns_snapshot() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    // 先做一次查询让计数器非零
    let _ = execute_as_admin(db, &req(&t, DsqpOperation::Select)).expect("select ok");
    let resp = execute_as_admin(db, &req(&t, DsqpOperation::Metrics)).expect("metrics ok");
    assert_eq!(resp.status, "ok");
    assert_eq!(resp.operation, "metrics");
    assert_eq!(resp.data.len(), 1);
    let row = &resp.data[0];
    assert!(row.get("query_count").is_some());
    assert!(row.get("error_count").is_some());
    assert!(row.get("total_latency_us").is_some());
    assert!(row.get("avg_latency_us").is_some());
}

// ---------------- executor/transaction.rs ----------------

fn txn_id_of(resp: &pks_db::protocol::DsqpResponse) -> String {
    resp.data[0]["transaction_id"]
        .as_str()
        .expect("transaction_id in response")
        .to_string()
}

#[test]
fn transaction_begin_returns_active_txn() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let resp = execute_as_admin(db, &req(&t, DsqpOperation::Begin)).expect("begin ok");
    assert_eq!(resp.status, "success");
    let txn = txn_id_of(&resp);
    assert!(txn.starts_with("txn_"));
    assert_eq!(resp.data[0]["status"], json!("active"));
    assert!(resp.data[0]["ttl_seconds"].as_u64().is_some());
}

#[test]
fn transaction_begin_then_commit() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let begin = execute_as_admin(db, &req(&t, DsqpOperation::Begin)).expect("begin ok");
    let txn = txn_id_of(&begin);

    let mut commit_req = req(&t, DsqpOperation::Commit);
    commit_req.via.insert("transaction_id".into(), txn);
    let resp = execute_as_admin(db, &commit_req).expect("commit ok");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "commit");
}

#[test]
fn transaction_begin_then_rollback() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let begin = execute_as_admin(db, &req(&t, DsqpOperation::Begin)).expect("begin ok");
    let txn = txn_id_of(&begin);

    let mut rb_req = req(&t, DsqpOperation::Rollback);
    rb_req.via.insert("transaction_id".into(), txn);
    let resp = execute_as_admin(db, &rb_req).expect("rollback ok");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "rollback");
}

#[test]
fn transaction_commit_without_id_rejected() {
    let handle = make_db();
    let db = &handle.db;
    // 不提供 transaction_id → ValidationError
    let res = execute_as_admin(db, &req(handle.first_table(), DsqpOperation::Commit));
    assert!(res.is_err());
}

#[test]
fn transaction_commit_unknown_id_is_idempotent() {
    let handle = make_db();
    let db = &handle.db;
    let t = handle.first_table().to_string();
    let mut commit_req = req(&t, DsqpOperation::Commit);
    commit_req
        .via
        .insert("transaction_id".into(), "txn_ghost_unknown".into());
    // 未知 txn_id 拒绝（fail-closed，c25fc0ed 2026-08-28 语义：静默 no-op 成功是
    // 协议面语义错误——调用方无从得知事务根本不存在；原断言"幂等成功"系该变更
    // 未同步的遗留断言，plan41 §11.20 校准）。
    // 注意区分：已终结事务（finalized 登记）二次 COMMIT 仍幂等成功——
    // 见 transaction.rs 守卫的 §11.20 注释与 executor_transaction_tests 契约。
    let res = execute_as_admin(db, &commit_req);
    assert!(res.is_err(), "unknown (never-begun) txn_id must be rejected (fail-closed)");
}

#[test]
fn transaction_rollback_without_id_rejected() {
    let handle = make_db();
    let db = &handle.db;
    // 不提供 transaction_id → ValidationError
    let res = execute_as_admin(db, &req(handle.first_table(), DsqpOperation::Rollback));
    assert!(res.is_err());
}
