use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn schema() -> (Vec<String>, Vec<FieldType>) {
    (
        vec!["id".to_string(), "v".to_string()],
        vec![FieldType::I64, FieldType::F64],
    )
}

#[test]
fn build_block_only_shapes() {
    let (names, types) = schema();
    let rows = vec![
        (1, vec![CompactValue::I64(1), CompactValue::F64(1.5)]),
        (2, vec![CompactValue::I64(2), CompactValue::F64(2.5)]),
    ];
    let b = crate::pax_backend::PaxTable::build_block_only(rows, &names, &types);
    assert_eq!(b.row_count, 2);
    assert_eq!(b.keys, vec![1, 2]);
    assert!(b.deleted.iter().all(|d| !d));
}

#[test]
fn build_block_empty_rows_ok() {
    let (names, types) = schema();
    let b = crate::pax_backend::PaxTable::build_block_only(vec![], &names, &types);
    assert_eq!(b.row_count, 0);
    assert!(b.keys.is_empty());
}

#[test]
fn v3_roundtrip_via_raw() {
    // v3（raw LE）与 v2（tag+XOR）双格式：块内数据可读回
    let (names, types) = schema();
    let rows: Vec<(i64, Vec<CompactValue>)> = (1..=5)
        .map(|i| (i, vec![CompactValue::I64(i), CompactValue::F64(i as f64)]))
        .collect();
    let b = crate::pax_backend::PaxTable::build_block_only(rows, &names, &types);
    assert_eq!(b.row_count, 5);
    // scan_rows 全行读回（覆盖 build 正确性）
    let back = b.scan_rows(&names);
    assert_eq!(back.len(), 5);
    assert_eq!(back[0].key, 1);
    assert_eq!(back[4].key, 5);
}

#[test]
fn flush_buffer_compact_noop_on_empty() {
    let entity = EntityDef {
        table_name: "fc".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut t = crate::pax_backend::PaxTable::new(&entity);
    t.flush_buffer_compact(); // 空 compact buffer：无操作不 panic
    assert!(t.scan_all().is_empty());
}
