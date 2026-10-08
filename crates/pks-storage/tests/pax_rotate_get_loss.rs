//! wire_compare v11 根因复现：PaxBackend 热区水位旋转（HOT_REGION_MAX_ROWS
//! =8192）后部分 key 的 get 丢行（线上 pgwire 实锤：10000 行灌入后点查
//! 部分 key 0 行，scan 可见；in-process BitcaskBackend 无此问题——
//! 差异即 rotate 链）。
//!
//! 运行：cargo test -p pks-storage --test pax_rotate_get_loss -- --nocapture
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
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
fn rotate_then_full_get_integrity() {
    let b = PaxBackend::new();
    b.create_table(&acc_entity()).unwrap();

    // 10 批 × 1000 行（HashMap 形态，线上 pgwire 上游同款）
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, m)
            })
            .collect();
        let refs: Vec<(i64, HashMap<String, serde_json::Value>)> = rows;
        b.insert_many_with_txn("acc", &refs, None).unwrap();
    }

    let total = b.scan("acc").unwrap().len();
    eprintln!("scan total = {total}");

    // 全 key get 体检
    let mut missing = Vec::new();
    let mut null_aid = Vec::new();
    for g in 1..=10000 {
        match b.get("acc", g).unwrap() {
            None => missing.push(g),
            Some(row) => {
                let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
                if matches!(aid, Some(CompactValue::Null)) | aid.is_none() {
                    null_aid.push(g);
                }
            }
        }
    }
    eprintln!("get missing = {} (sample {:?})", missing.len(), &missing[..missing.len().min(5)]);
    eprintln!("null-aid rows = {} (sample {:?})", null_aid.len(), &null_aid[..null_aid.len().min(5)]);
    assert!(missing.is_empty(), "rotate 后 get 丢 {} 行", missing.len());
    assert!(null_aid.is_empty(), "rotate 后 {} 行 aid 为 Null", null_aid.len());
}

#[test]
fn forced_rotate_then_full_get_integrity() {
    let b = PaxBackend::new();
    b.create_table(&acc_entity()).unwrap();
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, m)
            })
            .collect();
        b.insert_many_with_txn("acc", &rows, None).unwrap();
    }

    // 强制旋转（线上水位触发的同款函数）
    let rotated = b.rotate_hot_to_cold_force("acc").unwrap();
    eprintln!("rotated rows = {rotated}");

    let mut missing = Vec::new();
    let mut null_aid = Vec::new();
    for g in 1..=10000 {
        match b.get("acc", g).unwrap() {
            None => missing.push(g),
            Some(row) => {
                let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
                if matches!(aid, Some(CompactValue::Null)) | aid.is_none() {
                    null_aid.push(g);
                }
            }
        }
    }
    eprintln!("after rotate: missing={} null_aid={}", missing.len(), null_aid.len());
    assert!(missing.is_empty(), "强制旋转后 get 丢 {} 行: {:?}", missing.len(), &missing[..missing.len().min(8)]);
    assert!(null_aid.is_empty(), "旋转后 {} 行 aid 为 Null", null_aid.len());
}
