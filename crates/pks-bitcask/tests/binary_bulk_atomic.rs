//! F1 连带诊断（wire_compare v11 终局假设）：executor BulkInsert 实走
//! `insert_many_binary`（CompactValue 列序直灌），而此前复现用的
//! `insert_many_with_txn`（HashMap→hashmap_to_row→Row 路径）——两条路径
//! 产出的 journal 行字节可能不同。本测试按 insert_persist.rs 的真实链路
//! （values_to_compact 按实体列序 → insert_many_binary）灌行后立即
//! update_atomic 验证。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{values_to_compact, StorageBackend};
use std::collections::HashMap;

fn acc_entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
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
fn binary_bulk_insert_then_atomic() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();

    let mut rows: Vec<(i64, Vec<pks_common::value::CompactValue>)> = Vec::new();
    for g in 1..=1000 {
        let mut hm = HashMap::new();
        hm.insert("aid".to_string(), serde_json::json!(g));
        hm.insert("bid".to_string(), serde_json::json!(1));
        hm.insert("abalance".to_string(), serde_json::json!(0));
        hm.insert("filler".to_string(), serde_json::json!(""));
        rows.push((g, values_to_compact(&hm, &field_names)));
    }
    let refs: Vec<(i64, &[pks_common::value::CompactValue])> =
        rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    be.insert_many_binary("t", &refs).unwrap();

    // 立即算术（record_cache 未被挤出的窗口）
    let mut add = HashMap::new();
    add.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
    let r1 = be.update_atomic_with_txn("t", 1, &add, None);
    eprintln!("binary bulk row add (cached): {r1:?}");
    assert!(r1.is_ok(), "binary 直灌行 $add 应成功: {r1:?}");
}
