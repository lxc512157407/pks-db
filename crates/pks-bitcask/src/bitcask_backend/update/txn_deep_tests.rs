use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::collections::HashMap;
use std::sync::Arc;

fn backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().unwrap()
}

fn entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn full_row(key: i64, v: i64, s: &str) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["id".into(), "v".into(), "s".into()]),
        values: vec![
            CompactValue::I64(key),
            CompactValue::I64(v),
            CompactValue::String(s.into()),
        ]
        .into(),
     system_values: std::collections::HashMap::new()}
}

fn get_v(b: &BitcaskBackend, table: &str, key: i64) -> Option<i64> {
    b.get(table, key).unwrap().map(|row| {
        row.values
            .iter()
            .zip(row.field_names.iter())
            .find(|(_, n)| n.as_str() == "v")
            .and_then(|(v, _)| v.to_json_value().as_i64())
    })
    .flatten()
}

/// A76: insert_row_with_txn_impl 的 rollback 语义——回滚删除插入的行
#[test]
fn insert_with_txn_rollback_deletes_row() {
    let b = backend();
    b.create_table(&entity("txn_ins")).unwrap();
    b.begin("txn-ins-1").unwrap();
    b.insert_row_with_txn_impl("txn_ins", &full_row(1, 100, "a"), Some("txn-ins-1")).unwrap();
    // 事务内可见
    assert_eq!(get_v(&b, "txn_ins", 1), Some(100));
    // 回滚 → 行被删除（A76 快照删除契约）
    b.rollback("txn-ins-1").unwrap();
    assert!(
        b.get("txn_ins", 1).unwrap().is_none() || get_v(&b, "txn_ins", 1).is_none(),
        "rollback 后插入行应不可见"
    );
}

/// insert_row_with_txn_impl commit 语义——提交后行持久
#[test]
fn insert_with_txn_commit_persists() {
    let b = backend();
    b.create_table(&entity("txn_com")).unwrap();
    b.begin("txn-com-1").unwrap();
    b.insert_row_with_txn_impl("txn_com", &full_row(1, 100, "a"), Some("txn-com-1")).unwrap();
    b.commit("txn-com-1").unwrap();
    assert_eq!(get_v(&b, "txn_com", 1), Some(100), "commit 后行存在");
}

/// update_binary_with_txn rollback——二进制路径的 txn 回滚
#[test]
fn update_binary_with_txn_rollback_restores() {
    let b = backend();
    b.create_table(&entity("txn_ub")).unwrap();
    b.insert_row_impl("txn_ub", &full_row(1, 100, "x")).unwrap();

    b.begin("txn-ub-1").unwrap();
    let updates = vec![
        CompactValue::I64(1),
        CompactValue::I64(555),
        CompactValue::String("changed".into()),
    ];
    b.update_binary_with_txn_impl("txn_ub", 1, &updates, Some("txn-ub-1")).unwrap();
    assert_eq!(get_v(&b, "txn_ub", 1), Some(555), "txn 内新值可见");
    b.rollback("txn-ub-1").unwrap();
    assert_eq!(get_v(&b, "txn_ub", 1), Some(100), "rollback 还原旧值");
}

/// update_atomic_with_txn rollback——原子算子路径的 txn 回滚
#[test]
fn update_atomic_with_txn_rollback_restores() {
    let b = backend();
    b.create_table(&entity("txn_ua")).unwrap();
    b.insert_row_impl("txn_ua", &full_row(1, 100, "x")).unwrap();

    b.begin("txn-ua-1").unwrap();
    b.update_atomic_with_txn(
        "txn_ua",
        1,
        &HashMap::from([("v".to_string(), serde_json::json!({"$inc": 50}))]),
        Some("txn-ua-1"),
    )
    .unwrap();
    assert_eq!(get_v(&b, "txn_ua", 1), Some(150), "txn 内 $inc 生效");
    b.rollback("txn-ua-1").unwrap();
    assert_eq!(get_v(&b, "txn_ua", 1), Some(100), "rollback 还原 $inc 前值");
}
