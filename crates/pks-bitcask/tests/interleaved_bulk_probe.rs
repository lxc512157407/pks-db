// F1 v11 final repro: bulk binary batches INTERLEAVED with update_atomic
// probes (production pa.sql shape: INSERT 1000 -> UPDATE probe -> INSERT
// 1000 -> UPDATE probe ...). All pure paths are green; this interleaving is
// the only untested combination. Expectation if buggy: later batches' rows
// deserialize fail on RMW -> fallback empty-values row overwrites (aid null).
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
fn interleaved_bulk_probe_integrity() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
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

        // interleave probe: +1 on batch start row (production ten.sql shape)
        let mut d = HashMap::new();
        d.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
        be.update_atomic_with_txn("t", start, &d, None).unwrap();

        // integrity check after each batch
        let all = be.scan("t").unwrap();
        let bad = all
            .iter()
            .filter(|r| r.iter().any(|(k, v)| k == "aid" && v.is_null()))
            .count();
        eprintln!("batch {}: rows={} aid_null={}", batch + 1, all.len(), bad);
        assert_eq!(bad, 0, "batch {} corrupt after interleaved probe", batch + 1);
    }

    // post: double-touch row 2 with literal then negative arith (production bad row)
    let mut lit = HashMap::new();
    lit.insert("abalance".to_string(), serde_json::json!(500));
    be.update_many_with_txn("t", &[2], &lit, None).unwrap();
    let mut neg = HashMap::new();
    neg.insert("abalance".to_string(), serde_json::json!({"$add": -700}));
    be.update_atomic_with_txn("t", 2, &neg, None).unwrap();
    let all = be.scan("t").unwrap();
    let bad = all
        .iter()
        .filter(|r| r.iter().any(|(k, v)| k == "aid" && v.is_null()))
        .count();
    eprintln!("after double-touch row2: rows={} aid_null={}", all.len(), bad);
    assert_eq!(bad, 0, "row2 corrupt after literal+negative-arith");
}

// v11 定案方向：scan 完整但 PK get 丢行——索引/record_cache 路径。
#[test]
fn pk_get_integrity_after_bulk() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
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
    }

    // PK get 体检：每个 key 都必须拿得到行
    let mut missing = Vec::new();
    for g in 1..=10000 {
        if be.get("t", g).unwrap().is_none() {
            missing.push(g);
        }
    }
    eprintln!("pk get missing: {} keys (first 5: {:?})", missing.len(), missing.iter().take(5).collect::<Vec<_>>());
    assert!(missing.is_empty(), "PK get 丢 {} 行", missing.len());
}
