use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use pks_common::value::CompactValue;

fn table_2col() -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "ut".into(),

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

    t.insert_compact_batch(vec![
        (1, vec![CompactValue::I64(1), CompactValue::I64(10)]),
        (2, vec![CompactValue::I64(2), CompactValue::I64(20)]),
    ]);

    t.flush_buffer();

    t
}

fn v_of(t: &crate::pax_backend::PaxTable, key: i64) -> i64 {
    t.scan_all()
        .iter()
        .find(|r| r.key == key)
        .and_then(|r| {
            r.values
                .get(1)
                .map(|v| v.to_json_value().as_i64().unwrap_or(-1))
        })
        .unwrap_or(-1)
}

#[test]

fn update_existing_buffer_hit() {
    // buffer 命中路径（🔴-13：直改不 flush）

    let mut t = table_2col();

    let mut ups = std::collections::HashMap::new();

    ups.insert("v".to_string(), serde_json::json!(99));

    assert!(t.update_row(1, &ups), "存在键更新 true");

    assert_eq!(v_of(&t, 1), 99, "行已更新");

    assert_eq!(v_of(&t, 2), 20, "他行不动");
}

#[test]

fn update_missing_row_no_effect() {
    let mut t = table_2col();

    let mut ups = std::collections::HashMap::new();

    ups.insert("v".to_string(), serde_json::json!(0));

    assert!(!t.update_row(999, &ups), "幽灵键 false");

    assert_eq!(t.scan_all().len(), 2, "幽灵键无副作用");
}

#[test]

fn update_preserves_row_count() {
    let mut t = table_2col();

    let mut ups = std::collections::HashMap::new();

    ups.insert("v".to_string(), serde_json::json!(77));

    assert!(t.update_row(2, &ups));

    assert_eq!(t.aggregate_count(), 2, "更新不增删行");
}
