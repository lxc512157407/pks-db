//! F1 连带修复回归（wire_compare 2026-10-08）：
//! ① INT 列原子运算产出非整数（`SET v = v / 5` = 5.4）必须显式报错——
//!    V3 typeless 行格式按 schema 列类型解码，运行时 F64 写进去会被按
//!    I64 读回（5.4 → 4617765877924338074 位模式污染，全表 scan 脏值）；
//! ② F64 列除法的 5.4 落盘读回保持数值。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::storage_backend::StorageBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use std::collections::HashMap;
use std::sync::Arc;

fn entity_with(field_type: FieldType) -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn int_column_non_integer_div_rejected() {
    let be = Arc::new(BitcaskBackend::open_memory().unwrap());
    be.create_table(&entity_with(FieldType::I64)).unwrap();
    let mut r = HashMap::new();
    r.insert("id".to_string(), serde_json::json!(1));
    r.insert("v".to_string(), serde_json::json!(27));
    be.insert("t", 1, r).unwrap();

    let mut d = HashMap::new();
    d.insert("v".to_string(), serde_json::json!({"$div": 5}));
    let err = be.update_atomic_with_txn("t", 1, &d, None);
    assert!(err.is_err(), "INT 列非整数除法必须报错，实际: {:?}", err.ok().map(|_| ()));
    // 原值不被破坏
    let row = be.get("t", 1).unwrap().expect("row");
    let v = row.iter().find(|(k, _)| *k == "v").map(|(_, v)| v.to_json_value());
    assert_eq!(v, Some(serde_json::json!(27)));
}

#[test]
fn int_column_exact_div_ok() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&entity_with(FieldType::I64)).unwrap();
    let mut r = HashMap::new();
    r.insert("id".to_string(), serde_json::json!(1));
    r.insert("v".to_string(), serde_json::json!(30));
    be.insert("t", 1, r).unwrap();
    let mut d = HashMap::new();
    d.insert("v".to_string(), serde_json::json!({"$div": 5}));
    be.update_atomic_with_txn("t", 1, &d, None).unwrap();
    let row = be.get("t", 1).unwrap().expect("row");
    let v = row.iter().find(|(k, _)| *k == "v").map(|(_, v)| v.to_json_value());
    assert_eq!(v, Some(serde_json::json!(6)), "整除保持 I64");
}

#[test]
fn f64_column_div_roundtrip() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&entity_with(FieldType::F64)).unwrap();
    let mut r = HashMap::new();
    r.insert("id".to_string(), serde_json::json!(1));
    r.insert("v".to_string(), serde_json::json!(27.0));
    be.insert("t", 1, r).unwrap();
    let mut d = HashMap::new();
    d.insert("v".to_string(), serde_json::json!({"$div": 5}));
    be.update_atomic_with_txn("t", 1, &d, None).unwrap();
    // 点查 + scan 双路径回读
    let row = be.get("t", 1).unwrap().expect("row");
    let v = row.iter().find(|(k, _)| *k == "v").map(|(_, v)| v.to_json_value());
    assert_eq!(v, Some(serde_json::json!(5.4)));
    let rows = be.scan("t").unwrap();
    let sv = rows[0].iter().find(|(k, _)| *k == "v").map(|(_, v)| v.to_json_value());
    assert_eq!(sv, Some(serde_json::json!(5.4)), "scan 回读同样必须 5.4");
}
