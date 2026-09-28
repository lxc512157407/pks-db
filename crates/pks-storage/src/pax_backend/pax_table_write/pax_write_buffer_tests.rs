use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn table_with_rows(n: i64) -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "w".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut t = crate::pax_backend::PaxTable::new(&entity);
    let rows: Vec<(i64, Vec<CompactValue>)> = (1..=n)
        .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 10)]))
        .collect();
    t.insert_compact_batch(rows);
    t
}

#[test]
fn flush_buffer_moves_rows_to_blocks() {
    let mut t = table_with_rows(50);
    assert!(
        !t.buffer.is_empty() || t.blocks.is_empty(),
        "插入后行在 buffer"
    );
    t.flush_buffer();
    // flush 后行进块（小批量可能并块）
    assert!(t.scan_all().len() >= 50, "flush 不丢行");
}

#[test]
fn flush_empty_buffer_noop() {
    let mut t = table_with_rows(3);
    t.flush_buffer();
    let before = t.blocks.len();
    t.flush_buffer(); // 二次 flush：空 buffer 无操作
    assert_eq!(t.blocks.len(), before);
}

#[test]
fn recluster_without_key_zero() {
    // 无 cluster_by：返回 0 无操作
    let mut t = table_with_rows(5);
    t.flush_buffer();
    assert_eq!(t.recluster_sorted(), 0, "无键 0");
}

#[test]
fn insert_flush_roundtrip_count() {
    let mut t = table_with_rows(100);
    t.flush_buffer();
    assert_eq!(t.scan_all().len(), 100, "百行往返");
    assert_eq!(t.aggregate_count(), 100);
}
