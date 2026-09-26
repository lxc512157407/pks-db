use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};



fn table() -> crate::pax_backend::PaxTable {

    let entity = EntityDef {

        table_name: "dt".into(),

        fields: vec![FieldDef {

            name: "id".into(),

            field_type: FieldType::I64,

            primary_key: true,

            ..Default::default()

        }],

        ..Default::default()

    };

    let mut t = crate::pax_backend::PaxTable::new(&entity);

    t.insert_compact_batch(vec![

        (1, vec![pks_common::value::CompactValue::I64(1)]),

        (2, vec![pks_common::value::CompactValue::I64(2)]),

    ]);

    t.flush_buffer();

    t

}



#[test]

fn delete_existing_row_true_and_count_drops() {

    let mut t = table();

    assert!(t.delete_row(1), "存在键删除 true");

    assert_eq!(t.scan_all().len(), 1, "剩 1 行");

    assert_eq!(t.aggregate_count(), 1);

}



#[test]

fn delete_missing_row_false() {

    let mut t = table();

    assert!(!t.delete_row(999), "幽灵键 false");

    assert_eq!(t.scan_all().len(), 2, "数据未动");

}



#[test]

fn delete_twice_second_false() {

    let mut t = table();

    assert!(t.delete_row(1));

    assert!(!t.delete_row(1), "二删同键 false（幂等）");

}



#[test]

fn delete_all_rows_empty_scan() {

    let mut t = table();

    assert!(t.delete_row(1) && t.delete_row(2));

    assert!(t.scan_all().is_empty());

    assert_eq!(t.aggregate_count(), 0);

}

