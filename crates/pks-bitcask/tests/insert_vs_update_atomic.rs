//! F1 连带诊断（wire_compare v11，2026-10-08）：pgwire 实测契约——
//! 批量 INSERT 灌入的行 `SET v = v + 1`（$add）报 "unsupported atomic
//! operation type"；同一行先字面量 `SET v = 5` 再算术即正常。
//! 本测试在 BitcaskBackend 层对照两条写入路径的行在 update_atomic
//! 读回的类型形态，钉住差异点。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn insert_vs_update_row_atomic_add() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&entity()).unwrap();
    // 行 1：单行 insert
    let mut r = HashMap::new();
    r.insert("id".to_string(), serde_json::json!(1));
    r.insert("v".to_string(), serde_json::json!(10));
    be.insert("t", 1, r).unwrap();
    // 行 2：update_many 字面量路径写入（模拟字面量 SET 触达过的行）
    let mut r2 = HashMap::new();
    r2.insert("id".to_string(), serde_json::json!(2));
    r2.insert("v".to_string(), serde_json::json!(20));
    be.insert("t", 2, r2).unwrap();
    let mut setv = HashMap::new();
    setv.insert("v".to_string(), serde_json::json!(20));
    be.update_many_with_txn("t", &[2], &setv, None).unwrap();

    // 两条行各跑 $add
    let mut add = HashMap::new();
    add.insert("v".to_string(), serde_json::json!({"$add": 1}));
    let r1 = be.update_atomic_with_txn("t", 1, &add, None);
    let r2 = be.update_atomic_with_txn("t", 2, &add, None);
    eprintln!("insert-row add: {r1:?}, updated-row add: {r2:?}");
    assert!(r1.is_ok(), "INSERT 行 $add 应成功: {r1:?}");
    assert!(r2.is_ok(), "UPDATE 行 $add 应成功: {r2:?}");
}
