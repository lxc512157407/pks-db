use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn clustered_table() -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "rc".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "k".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut t = crate::pax_backend::PaxTable::new(&entity);
    // 乱序插入：k 列 5,1,4,2,3
    let rows: Vec<(i64, Vec<CompactValue>)> = vec![
        (1, vec![CompactValue::I64(1), CompactValue::I64(5)]),
        (2, vec![CompactValue::I64(2), CompactValue::I64(1)]),
        (3, vec![CompactValue::I64(3), CompactValue::I64(4)]),
        (4, vec![CompactValue::I64(4), CompactValue::I64(2)]),
        (5, vec![CompactValue::I64(5), CompactValue::I64(3)]),
    ];
    t.insert_compact_batch(rows);
    t.flush_buffer();
    // 设聚类键（pub 字段直设）
    t.cluster_by = Some("k".to_string());
    t
}

#[test]
fn recluster_sorts_by_cluster_key() {
    let mut t = clustered_table();
    let alive = t.recluster_sorted();
    assert_eq!(alive, 5, "全存活");
    // 重排后按 k 列升序扫描
    let rows = t.scan_all();
    let ks: Vec<i64> = rows
        .iter()
        .map(|r| r.values[1].to_json_value().as_i64().unwrap_or(-1))
        .collect();
    let mut sorted = ks.clone();
    sorted.sort();
    assert_eq!(ks, sorted, "k 列聚簇序: {ks:?}");
}

#[test]
fn recluster_preserves_row_count_and_keys() {
    let mut t = clustered_table();
    let _ = t.recluster_sorted();
    let rows = t.scan_all();
    assert_eq!(rows.len(), 5);
    let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    keys.sort();
    assert_eq!(keys, vec![1, 2, 3, 4, 5], "键集不变（只重排不丢行）");
}

#[test]
fn recluster_unknown_key_zero() {
    let mut t = clustered_table();
    t.cluster_by = Some("ghost_col".to_string());
    assert_eq!(t.recluster_sorted(), 0, "未知键 0 无操作");
}
