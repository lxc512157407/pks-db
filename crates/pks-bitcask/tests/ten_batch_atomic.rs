//! F1 连带诊断（wire_compare v11）：pgwire 实测——单表连灌 10 批×1000 行，
//! 前 4 批后的算术探针 ✅，第 5 批起（累计 5001+ 行）全 ❌
//! "unsupported atomic operation type"。bitcask 层复现（跳过 pgwire/executor），
//! 钉死是否纯存储层累计态 bug。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn acc_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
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
fn ten_batches_threshold_repro() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity("t")).unwrap();
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let mut rows = Vec::new();
        for g in start..start + 1000 {
            let mut r = HashMap::new();
            r.insert("aid".to_string(), serde_json::json!(g));
            r.insert("bid".to_string(), serde_json::json!(1));
            r.insert("abalance".to_string(), serde_json::json!(0));
            r.insert("filler".to_string(), serde_json::json!(""));
            rows.push((g, r));
        }
        be.insert_many_with_txn("t", &rows, None).unwrap();
        // 本批首行算术探针
        let mut add = HashMap::new();
        add.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
        let r = be.update_atomic_with_txn("t", start, &add, None);
        eprintln!("batch {} (aid={}): {:?}", batch + 1, start, r);
    }
}
