use crate::pax_backend::PaxTable;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use pks_common::value::CompactValue;

use serde_json::json;

fn table_3rows() -> PaxTable {
    let entity = EntityDef {
        table_name: "scan_t".into(),

        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],

        ..Default::default()
    };

    let mut t = PaxTable::new(&entity);

    t.insert_compact_batch(vec![
        (
            1,
            vec![CompactValue::I64(1), CompactValue::String("a".into())],
        ),
        (
            2,
            vec![CompactValue::I64(2), CompactValue::String("b".into())],
        ),
        (
            3,
            vec![CompactValue::I64(3), CompactValue::String("c".into())],
        ),
    ]);

    t
}

#[test]

fn scan_all_returns_buffer_rows() {
    let t = table_3rows();

    let rows = t.scan_all();

    assert_eq!(rows.len(), 3);

    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

    assert_eq!(keys, vec![1, 2, 3]);
}

#[test]

fn scan_projected_subset_columns() {
    let t = table_3rows();

    let rows = t.scan_projected(&["name".to_string()]);

    assert_eq!(rows.len(), 3);

    // 只含 name 列

    assert!(rows.iter().all(|r| r.field_names.as_ref().len() == 1));

    assert!(rows.iter().all(|r| r.field_names[0] == "name"));
}

#[test]

fn scan_filtered_by_field() {
    let t = table_3rows();

    let filters: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::from([("id".to_string(), json!(2))]);

    let rows = t.scan_filtered(&filters);

    assert_eq!(rows.len(), 1, "单行命中");

    assert_eq!(rows[0].key, 2);
}

#[test]

fn scan_filtered_no_match_empty() {
    let t = table_3rows();

    let filters: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::from([("id".to_string(), json!(999))]);

    assert!(t.scan_filtered(&filters).is_empty());
}

#[test]

fn scan_filtered_projected_combo() {
    let t = table_3rows();

    let filters: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::from([("name".to_string(), json!("a"))]);

    let rows = t.scan_filtered_projected(&filters, &["id".to_string()]);

    assert_eq!(rows.len(), 1);

    assert_eq!(rows[0].key, 1);
}
