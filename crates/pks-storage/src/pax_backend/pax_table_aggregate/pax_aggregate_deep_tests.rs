use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn table(fields: Vec<(&str, FieldType)>) -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "agg".into(),

        fields: fields
            .into_iter()
            .enumerate()
            .map(|(i, (name, field_type))| FieldDef {
                name: name.into(),

                field_type,

                primary_key: i == 0,

                ..Default::default()
            })
            .collect(),

        ..Default::default()
    };

    crate::pax_backend::PaxTable::new(&entity)
}

fn i64_table() -> crate::pax_backend::PaxTable {
    table(vec![("id", FieldType::I64), ("v", FieldType::I64)])
}

#[test]

fn count_across_blocks_and_both_buffers() {
    let mut t = i64_table();

    // blocks 域：flush 3 行

    t.insert_compact_batch(
        (1..=3)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect(),
    );

    t.flush_buffer_compact();

    // buffer_compact 域：2 行

    t.insert_compact_batch(
        (4..=5)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect(),
    );

    // buffer 域（Vec<Value> JSON 路径）：2 行

    let mut r6 = std::collections::HashMap::new();

    r6.insert("id".to_string(), serde_json::json!(6));

    r6.insert("v".to_string(), serde_json::json!(6));

    let mut r7 = std::collections::HashMap::new();

    r7.insert("id".to_string(), serde_json::json!(7));

    r7.insert("v".to_string(), serde_json::json!(7));

    t.insert_row(6, r6);

    t.insert_row(7, r7);

    assert_eq!(t.aggregate_count(), 7, "三域计数合计");
}

#[test]

fn count_excludes_deleted() {
    let mut t = i64_table();

    t.insert_compact_batch(
        (1..=5)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect(),
    );

    t.flush_buffer_compact();

    // 删 2 行（buffer 命中直删路径）

    assert!(t.delete_row(1));

    assert!(t.delete_row(2));

    assert_eq!(t.aggregate_count(), 3, "删除行不计");
}

#[test]

fn sum_over_blocks_and_compact_buffer() {
    let mut t = i64_table();

    t.insert_compact_batch(
        (1..=4)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 10)]))
            .collect(),
    );

    t.flush_buffer_compact();

    t.insert_compact_batch(vec![(5, vec![CompactValue::I64(5), CompactValue::I64(50)])]);

    assert_eq!(
        t.aggregate_sum("v"),
        Some(150.0),
        "10+20+30+40（块）+50（buffer_compact）"
    );
}

#[test]

fn sum_unknown_field_none() {
    let t = i64_table();

    assert_eq!(t.aggregate_sum("ghost"), None);
}

#[test]

fn min_max_with_zone_map_fast_path() {
    let mut t = i64_table();

    t.insert_compact_batch(
        (1..=6)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 7)]))
            .collect(),
    );

    t.flush_buffer_compact();

    let min = t.aggregate_min("v").unwrap();

    let max = t.aggregate_max("v").unwrap();

    assert_eq!(min.as_i64(), Some(7));

    assert_eq!(max.as_i64(), Some(42));
}

#[test]

fn min_max_excludes_deleted_rows() {
    let mut t = i64_table();

    t.insert_compact_batch(
        (1..=3)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect(),
    );

    t.flush_buffer_compact();

    t.delete_row(1); // 删最小值行

    assert_eq!(
        t.aggregate_min("v").unwrap().as_i64(),
        Some(2),
        "删除行不参与 min"
    );
}

#[test]

fn avg_across_domains() {
    let mut t = i64_table();

    t.insert_compact_batch(
        (1..=4)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect(),
    );

    t.flush_buffer_compact();

    t.insert_compact_batch(vec![(5, vec![CompactValue::I64(5), CompactValue::I64(5)])]);

    // (1+2+3+4+5)/5 = 3

    assert_eq!(t.aggregate_avg("v"), Some(3.0));
}

#[test]

fn avg_empty_none() {
    let t = i64_table();

    assert_eq!(t.aggregate_avg("v"), None, "空表无有效值 None");
}

#[test]

fn f64_column_aggregates() {
    let mut t = table(vec![("id", FieldType::I64), ("f", FieldType::F64)]);

    t.insert_compact_batch(vec![
        (1, vec![CompactValue::I64(1), CompactValue::F64(1.5)]),
        (2, vec![CompactValue::I64(2), CompactValue::F64(2.5)]),
        (3, vec![CompactValue::I64(3), CompactValue::F64(0.5)]),
    ]);

    t.flush_buffer_compact();

    assert_eq!(t.aggregate_sum("f"), Some(4.5));

    assert_eq!(t.aggregate_avg("f"), Some(1.5));

    assert_eq!(t.aggregate_min("f").unwrap().as_f64(), Some(0.5));

    assert_eq!(t.aggregate_max("f").unwrap().as_f64(), Some(2.5));
}

#[test]

fn str_column_sum_zero_but_count_alive() {
    // Str 列 sum_numeric=0（非数值），但 count 正常——语义锁定

    let mut t = table(vec![("id", FieldType::I64), ("s", FieldType::String)]);

    let ss = |s: &str| CompactValue::SmallStr(pks_common::value::SmallStr::new(s).unwrap());

    t.insert_compact_batch(vec![
        (1, vec![CompactValue::I64(1), ss("a")]),
        (2, vec![CompactValue::I64(2), ss("b")]),
    ]);

    t.flush_buffer_compact();

    assert_eq!(t.aggregate_count(), 2);

    assert_eq!(
        t.aggregate_sum("s"),
        Some(0.0),
        "非数值列 sum=0（宽松语义）"
    );
}

#[test]

fn agg_result_as_f64_matrix() {
    assert_eq!(AggResult::Sum(2.5).as_f64(), Some(2.5));

    assert_eq!(AggResult::Count(7).as_f64(), Some(7.0));

    assert_eq!(AggResult::Avg(None).as_f64(), None);

    assert_eq!(AggResult::Avg(Some(1.25)).as_f64(), Some(1.25));

    assert_eq!(AggResult::Min(None).as_f64(), None);

    assert_eq!(
        AggResult::Min(Some(ColumnValue::I64(9))).as_f64(),
        Some(9.0)
    );

    assert_eq!(
        AggResult::Max(Some(ColumnValue::F64(1.5))).as_f64(),
        Some(1.5)
    );
}

#[test]

fn aggregate_json_buffer_domain() {
    // buffer（Vec<Value>）域的聚合（insert_row JSON 路径）

    let mut t = i64_table();

    for (k, v) in [(1i64, 10i64), (2, 20)] {
        let mut r = std::collections::HashMap::new();

        r.insert("id".to_string(), serde_json::json!(k));

        r.insert("v".to_string(), serde_json::json!(v));

        t.insert_row(k, r);
    }

    assert_eq!(t.aggregate_count(), 2, "buffer 行计数");

    assert_eq!(t.aggregate_sum("v"), Some(30.0), "buffer 行求和");

    assert_eq!(t.aggregate_min("v").unwrap().as_i64(), Some(10));
}
