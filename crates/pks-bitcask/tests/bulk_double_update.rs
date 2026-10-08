// F1 v11 matrix: bulk-inserted rows (1000 via insert_many_binary) vs
// small single-insert rows, then DOUBLE update_atomic on one row.
// Production symptom: 2nd update loses aid column (row becomes aid=null),
// count(*) keeps row, count(aid) drops by 1. Small-table psql matrix is
// healthy, so suspect: bulk-inserted row deserialize failure on 2nd RMW
// pass -> fallback Row with empty values -> silent misalignment.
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

fn bulk_1000(be: &BitcaskBackend, field_names: &[String]) {
    let rows: Vec<(i64, Vec<pks_common::value::CompactValue>)> = (1..=1000)
        .map(|g| {
            let mut hm = HashMap::new();
            hm.insert("aid".to_string(), serde_json::json!(g));
            hm.insert("bid".to_string(), serde_json::json!(1));
            hm.insert("abalance".to_string(), serde_json::json!(100));
            hm.insert("filler".to_string(), serde_json::json!(""));
            (g, values_to_compact(&hm, field_names))
        })
        .collect();
    let refs: Vec<(i64, &[pks_common::value::CompactValue])> =
        rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    be.insert_many_binary("t", &refs).unwrap();
}

fn lit_set(be: &BitcaskBackend, key: i64) {
    let mut d = HashMap::new();
    d.insert("abalance".to_string(), serde_json::json!(500));
    be.update_many_with_txn("t", std::slice::from_ref(&key), &d, None).unwrap();
}

fn arith(be: &BitcaskBackend, key: i64) {
    let mut d = HashMap::new();
    d.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
    be.update_atomic_with_txn("t", key, &d, None).unwrap();
}

fn scan_integrity(be: &BitcaskBackend) -> (usize, usize) {
    let all = be.scan("t").unwrap();
    let bad = all
        .iter()
        .filter(|r| r.iter().any(|(k, v)| k == "aid" && v.is_null()))
        .count();
    (all.len(), bad)
}

#[test]
fn bulk_row_double_update_integrity() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();
    bulk_1000(&be, &field_names);

    let (n0, b0) = scan_integrity(&be);
    eprintln!("after bulk: rows={} aid_null={}", n0, b0);
    assert_eq!(b0, 0, "bulk insert rows should be clean");

    // touch row 2 twice: literal set then arithmetic
    lit_set(&be, 2);
    let (n1, b1) = scan_integrity(&be);
    eprintln!("after 1st touch (literal): rows={} aid_null={}", n1, b1);
    arith(&be, 2);
    let (n2, b2) = scan_integrity(&be);
    eprintln!("after 2nd touch (arith): rows={} aid_null={}", n2, b2);
    assert_eq!(b2, 0, "row corrupt after 2nd touch: aid_null={}", b2);

    // control: single arith touch on fresh row 3
    arith(&be, 3);
    let (n3, b3) = scan_integrity(&be);
    eprintln!("after 1st arith on row3: rows={} aid_null={}", n3, b3);
    assert_eq!(b3, 0);
}
