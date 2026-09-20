/// 事务测试
/// 覆盖 begin/commit/rollback 以及快照恢复
use pks_db::entity::EntityDef;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn make_backend() -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().unwrap();
    let entity = EntityDef {
        table_name: "accounts".into(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "balance".into(),
            field_type: pks_db::entity::FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    };
    // P4.R1：注入空 entity_graph（实例级隔离）后由 create_table 注册 schema。
    // 注意不能在这里预插 accounts 再 create_table：backend_impl 的防覆盖门
    // （contains_key 即拒绝）会以 "already exists" 拒之——预插与 create_table 二选一。
    let entity_graph = Arc::new(dashmap::DashMap::new());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).unwrap();
    backend
}

#[test]
fn test_transaction_begin_commit() {
    let backend = make_backend();
    backend
        .insert(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(100))]),
        )
        .unwrap();

    let txn = backend.begin("tx1").unwrap();
    assert_eq!(txn.txn_id, "tx1");

    // 事务内更新走 *_with_txn（快照归属事务），提交后新值可见。
    backend
        .update_with_txn(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(200))]),
            Some("tx1"),
        )
        .unwrap();

    backend.commit("tx1").unwrap();
    let row = backend.get("accounts", 1).unwrap().unwrap();
    assert_eq!(
        *row.get("balance").unwrap(),
        CompactValue::from_json_value(json!(200))
    );
}

#[test]
fn test_transaction_rollback() {
    let backend = make_backend();
    backend
        .insert(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(100))]),
        )
        .unwrap();

    backend.begin("tx1").unwrap();

    // 事务内写入必须走 *_with_txn 路径：普通 update/delete 的 txn_id=None
    // 不写 undo 快照，rollback 恢复不了旧值（rollback_impl 只回放 snapshot）。
    backend
        .update_with_txn(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(999))]),
            Some("tx1"),
        )
        .unwrap();

    backend.rollback("tx1").unwrap();

    // rollback 后应该恢复旧值
    let row = backend.get("accounts", 1).unwrap().unwrap();
    assert_eq!(
        *row.get("balance").unwrap(),
        CompactValue::from_json_value(json!(100))
    );
}

#[test]
fn test_transaction_duplicate_begin() {
    let backend = make_backend();
    backend.begin("tx1").unwrap();

    let result = backend.begin("tx1");
    assert!(result.is_err());
}

#[test]
fn test_transaction_commit_nonexistent() {
    let backend = make_backend();
    let result = backend.commit("ghost");
    assert!(result.is_err());
}

#[test]
fn test_transaction_rollback_nonexistent() {
    let backend = make_backend();
    let result = backend.rollback("ghost");
    assert!(result.is_err());
}

#[test]
fn test_transaction_rollback_delete() {
    let backend = make_backend();
    backend
        .insert(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(50))]),
        )
        .unwrap();

    backend.begin("tx1").unwrap();
    // 事务内删除走 *_with_txn（快照恢复语义），同上。
    backend.delete_with_txn("accounts", 1, Some("tx1")).unwrap();
    assert!(backend.get("accounts", 1).unwrap().is_none());

    backend.rollback("tx1").unwrap();

    // rollback 后数据恢复
    let row = backend.get("accounts", 1).unwrap().unwrap();
    assert_eq!(
        *row.get("balance").unwrap(),
        CompactValue::from_json_value(json!(50))
    );
}

#[test]
fn test_a_to_b_transfer() {
    let backend = make_backend();
    backend
        .insert(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(100))]),
        )
        .unwrap();
    backend
        .insert(
            "accounts",
            2,
            HashMap::from([("balance".into(), json!(100))]),
        )
        .unwrap();

    backend.begin("transfer").unwrap();

    // 事务内转账走 *_with_txn（快照归属事务）。
    backend
        .update_with_txn(
            "accounts",
            1,
            HashMap::from([("balance".into(), json!(50))]),
            Some("transfer"),
        )
        .unwrap();
    backend
        .update_with_txn(
            "accounts",
            2,
            HashMap::from([("balance".into(), json!(150))]),
            Some("transfer"),
        )
        .unwrap();

    backend.commit("transfer").unwrap();

    assert_eq!(
        *backend
            .get("accounts", 1)
            .unwrap()
            .unwrap()
            .get("balance")
            .unwrap(),
        CompactValue::from_json_value(json!(50))
    );
    assert_eq!(
        *backend
            .get("accounts", 2)
            .unwrap()
            .unwrap()
            .get("balance")
            .unwrap(),
        CompactValue::from_json_value(json!(150))
    );
}
