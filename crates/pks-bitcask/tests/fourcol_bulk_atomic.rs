//! F1 连带诊断（wire_compare v11 续）：pgbench_accounts 同构 4 列表
//! （INT,INT,INT,VARCHAR 尾列）批量灌入后 $add 报 unsupported 的
//! bitcask 层对照——排除/钉住「列数/尾 VARCHAR/批量 insert_many」变量。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn acc_entity() -> EntityDef {
    EntityDef {
        table_name: "acc".into(),
        fields: vec![
            FieldDef { name: "aid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn four_col_bulk_insert_then_atomic_add() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    // 批量 1000 行（模拟 seed_all.sql 的 1000 行 VALUES）
    let mut rows = Vec::new();
    for g in 1..=1000 {
        let mut r = HashMap::new();
        r.insert("aid".to_string(), serde_json::json!(g));
        r.insert("bid".to_string(), serde_json::json!(1));
        r.insert("abalance".to_string(), serde_json::json!(0));
        r.insert("filler".to_string(), serde_json::json!(""));
        rows.push((g, r));
    }
    be.insert_many_with_txn("acc", &rows, None).unwrap();

    // 纯 INSERT 行 $add
    let mut add = HashMap::new();
    add.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
    let r50 = be.update_atomic_with_txn("acc", 50, &add, None);
    eprintln!("bulk row add: {r50:?}");
    assert!(r50.is_ok(), "批量 INSERT 行 $add 应成功: {r50:?}");

    // get 形态
    let row = be.get("acc", 50).unwrap().unwrap();
    for (k, v) in row.iter() {
        eprintln!("col {k} = {:?}", v.to_json_value());
    }
}
