use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use pks_common::value::CompactValue;

fn table() -> crate::pax_backend::PaxTable {
    let entity = EntityDef {
        table_name: "sc".into(),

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
        (3, vec![CompactValue::I64(3), CompactValue::I64(30)]),
    ]);

    t.flush_buffer();

    t
}

#[test]

fn scan_columns_subset_projection() {
    let t = table();

    let chunks = t.scan_columns(&["v".to_string()], &Default::default());

    let total: usize = chunks.iter().map(|c| c.keys.len()).sum();

    assert_eq!(total, 3, "行数全量");

    assert!(
        chunks
            .iter()
            .all(|c| c.field_names == vec!["v".to_string()]),
        "单列投影"
    );
}

#[test]

fn scan_columns_excludes_keys() {
    let t = table();

    let excl = std::collections::HashSet::from([1i64]);

    let chunks = t.scan_columns(&["id".to_string()], &excl);

    let keys: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();

    assert!(
        !keys.contains(&1) && keys.contains(&2),
        "排除键生效: {keys:?}"
    );
}

#[test]

fn scan_keys_pruned_keys_only_shape() {
    // plan32 W2.5：仅键扫描——columns/field_names 恒空

    let t = table();

    let chunks = t.scan_keys_pruned(&Default::default(), &Default::default());

    let total: usize = chunks.iter().map(|c| c.keys.len()).sum();

    assert_eq!(total, 3);

    assert!(
        chunks
            .iter()
            .all(|c| c.columns.is_empty() && c.field_names.is_empty()),
        "零列 chunk"
    );
}

#[test]

fn scan_columns_pruned_hint_unknown_column_passthrough() {
    // 未知 hint 列 = 保守放行（多扫不算错）

    let t = table();

    let mut hints = std::collections::HashMap::new();

    hints.insert(
        "ghost".to_string(),
        pks_common::storage_backend::RangeHint {
            low: Some(pks_common::storage_backend::RangeBound::Inclusive(
                pks_common::storage_backend::NumericOrStr::I64(100),
            )),

            high: Some(pks_common::storage_backend::RangeBound::Inclusive(
                pks_common::storage_backend::NumericOrStr::I64(200),
            )),
        },
    );

    let chunks = t.scan_columns_pruned(&["id".to_string()], &Default::default(), &hints);

    let total: usize = chunks.iter().map(|c| c.keys.len()).sum();

    assert_eq!(total, 3, "未知列 hint 恒放行");
}
