//! 精确二分：漏 buffer 行的最小块数。
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;

fn tab0_entity() -> EntityDef {
    EntityDef {
        table_name: "tab0".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "col3".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn probe(n: i64) -> (usize, usize) {
    let backend = PaxBackend::new();
    backend.create_table(&tab0_entity()).expect("create");
    for pk in 0..n {
        let mut values = HashMap::new();
        values.insert("pk".to_string(), serde_json::json!(pk));
        values.insert("col3".to_string(), serde_json::json!(pk % 100000));
        backend.insert("tab0", pk, values).expect("insert");
    }
    let mut filters = HashMap::new();
    filters.insert("col3".to_string(), serde_json::json!({"$lte": 98765}));
    let f = backend.scan_filtered("tab0", &filters).expect("sf").len();
    (f, n as usize)
}

#[test]
fn pax_buffer_loss_staircase() {
    // 块数 0..=5 各配 buffer 1 行：4096+k*1024+1
    for blocks in 0..=6i64 {
        let n = blocks * 1024 + 1;
        let (f, e) = probe(n);
        println!("blocks={} buffer=1 → filtered={} expect={} {}", blocks, f, e, if f == e { "OK" } else { "LOSS" });
    }
    // buffer 多行的场景：5 块 + buffer 5 行
    let (f, e) = probe(5120 + 5);
    println!("blocks=5 buffer=5 → filtered={} expect={} {}", f, e, if f == e { "OK" } else { "LOSS" });
}
