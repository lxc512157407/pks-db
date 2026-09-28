use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use pks_common::value::CompactValue;

/// 多行表（单块）：删除过半触发块回收（tombstone 惰性重建）

fn table_many(n: i64) -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "tr".into(),

        fields: vec![FieldDef {
            name: "id".into(),

            field_type: FieldType::I64,

            primary_key: true,

            ..Default::default()
        }],

        ..Default::default()
    };

    let mut t = crate::pax_backend::PaxTable::new(&entity);

    let rows: Vec<(i64, Vec<CompactValue>)> =
        (1..=n).map(|i| (i, vec![CompactValue::I64(i)])).collect();

    t.insert_compact_batch(rows);

    t.flush_buffer();

    t
}

#[test]

fn delete_over_half_triggers_reclaim_semantics() {
    // 10 行删 6（>50%）：存活行语义不变（回收重建对调用方透明）

    let mut t = table_many(10);

    for i in 1..=6 {
        assert!(t.delete_row(i), "删 {i}");
    }

    // 存活 4 行仍可全量扫出，键正确

    let rows = t.scan_all();

    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

    assert_eq!(keys, vec![7, 8, 9, 10], "存活键集: {keys:?}");

    assert_eq!(t.aggregate_count(), 4);
}

#[test]

fn delete_under_half_keeps_tombstones() {
    // 10 行删 3（<50%）：不触发重建——行为透明（行数语义为准）

    let mut t = table_many(10);

    for i in 1..=3 {
        assert!(t.delete_row(i));
    }

    assert_eq!(t.aggregate_count(), 7);

    let keys: Vec<i64> = t.scan_all().iter().map(|r| r.key).collect();

    assert_eq!(keys, (4..=10).collect::<Vec<_>>());
}

#[test]

fn insert_row_i64_string_numeric_coercion() {
    // BATCH-28 27-🔴-2 回归锚点：tinyint(not null→I64) 列 INSERT '127.5'

    // 字符串原样落库 → 块推断 Str 列 → DF 读侧 non-nullable 崩。

    // 修复 = I64 列数字串按 MySQL ROUND（半远离零）矫正为整数落库。

    let entity = EntityDef {
        table_name: "t_coerce".into(),

        fields: vec![FieldDef {
            name: "id".into(),

            field_type: FieldType::I64,

            primary_key: true,

            ..Default::default()
        }],

        ..Default::default()
    };

    let mut t = crate::pax_backend::PaxTable::new(&entity);

    let mk = |s: &str| {
        let mut m = std::collections::HashMap::new();

        m.insert("id".to_string(), serde_json::json!(s));

        m
    };

    t.insert_row(1, mk("10"));

    t.insert_row(2, mk("127.5"));

    t.insert_row(3, mk("-0.5"));

    let rows = t.scan_all();

    let v: Vec<String> = rows
        .iter()
        .map(|r| {
            r.get("id")
                .map(|c| c.to_json_value().to_string())
                .unwrap_or_default()
        })
        .collect();

    assert!(v.iter().any(|s| s == "10"), "整数串直落: {v:?}");

    assert!(v.iter().any(|s| s == "128"), "127.5 半远离零→128: {v:?}");

    assert!(v.iter().any(|s| s == "-1"), "-0.5 半远离零→-1: {v:?}");
}

#[test]

fn full_delete_then_rescan_empty() {
    // 全删：块全空（reclaim 清壳路径）

    let mut t = table_many(6);

    for i in 1..=6 {
        assert!(t.delete_row(i));
    }

    assert!(t.scan_all().is_empty(), "全空");

    assert_eq!(t.aggregate_count(), 0);
}
