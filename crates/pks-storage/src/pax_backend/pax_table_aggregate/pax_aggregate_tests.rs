use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn table_3rows() -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "agg_t".into(),

        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],

        ..Default::default()
    };

    let mut t = crate::pax_backend::PaxTable::new(&entity);

    t.insert_compact_batch(vec![
        (1, vec![CompactValue::I64(1), CompactValue::F64(10.0)]),
        (2, vec![CompactValue::I64(2), CompactValue::F64(20.0)]),
        (3, vec![CompactValue::I64(3), CompactValue::F64(30.0)]),
    ]);

    t
}

#[test]

fn agg_result_as_f64_variants() {
    assert_eq!(AggResult::Sum(2.5).as_f64(), Some(2.5));

    assert_eq!(AggResult::Count(7).as_f64(), Some(7.0));

    assert_eq!(AggResult::Avg(None).as_f64(), None);

    assert_eq!(AggResult::Avg(Some(1.5)).as_f64(), Some(1.5));

    assert_eq!(
        AggResult::Min(Some(ColumnValue::I64(3))).as_f64(),
        Some(3.0)
    );
}

#[test]

fn count_includes_buffer_rows() {
    let t = table_3rows();

    assert_eq!(t.aggregate_count(), 3, "buffer 未旋转行计入 count");
}

#[test]

fn sum_over_f64_column() {
    let t = table_3rows();

    assert_eq!(t.aggregate_sum("v"), Some(60.0));

    // 未知列 → None

    assert_eq!(t.aggregate_sum("ghost"), None);
}

#[test]

fn min_max_over_columns() {
    let t = table_3rows();

    let min_v = t.aggregate_min("v").expect("min");

    let max_v = t.aggregate_max("v").expect("max");

    assert_eq!(min_v.as_f64(), Some(10.0));

    assert_eq!(max_v.as_f64(), Some(30.0));
}

#[test]

fn avg_divides_by_count() {
    let t = table_3rows();

    assert_eq!(t.aggregate_avg("v"), Some(20.0));
}
