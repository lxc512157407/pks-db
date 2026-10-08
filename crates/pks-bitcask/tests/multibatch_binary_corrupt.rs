//! F1 连带诊断（wire_compare v11 定案复现）：executor BulkInsert 形态 =
//! 多次独立 insert_many_binary 调用（每批 1000 行 CompactValue 列序）。
//! pgwire 实测该形态下第 3 批起 journal 行错位（DF count(aid) 只剩 2000/10000）。
//! bitcask 层复现：3+ 次独立 binary 批，逐批后用 scan 检查行完整性。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{values_to_compact, StorageBackend};
use std::collections::HashMap;

fn acc_entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef { name: "aid".to_string(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".to_string(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".to_string(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".to_string(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn multi_call_binary_batches_corrupt() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..5 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<pks_common::value::CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut hm = HashMap::new();
                hm.insert("aid".to_string(), serde_json::json!(g));
                hm.insert("bid".to_string(), serde_json::json!(1));
                hm.insert("abalance".to_string(), serde_json::json!(0));
                hm.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&hm, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[pks_common::value::CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        be.insert_many_binary("t", &refs).unwrap();

        // 批后体检：scan 全表，数 aid 非 null 行数
        let all = be.scan("t").unwrap();
        let aid_ok = all
            .iter()
            .filter(|r| r.iter().any(|(k, v)| k == &"aid".to_string() && !v.is_null()))
            .count();
        eprintln!("batch {}: total={}, aid_non_null={}", batch + 1, all.len(), aid_ok);
        assert_eq!(aid_ok, all.len(), "batch {} 后出现 aid=null 的错位行", batch + 1);
    }
}
