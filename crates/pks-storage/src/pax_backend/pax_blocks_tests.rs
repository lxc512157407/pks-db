//! pax_blocks.rs 补测（基线 40%）：块构建/扫描/投影/点查/typed 解码

use crate::pax_backend::PaxTable;
use crate::pax_backend::pax_blocks::{PaxBlock, column_get_compact, hex_encode};
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;

fn entity3() -> EntityDef {
    EntityDef {
        table_name: "blk_t".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn build_sample_block(row_count: usize) -> PaxBlock {
    let names: Vec<String> = entity3().fields.iter().map(|f| f.name.clone()).collect();
    let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (0..row_count)
        .map(|i| {
            (
                i as i64,
                [
                    ("id".to_string(), json!(i as i64)),
                    ("score".to_string(), json!((i * 10) as i64)),
                    ("name".to_string(), json!(format!("n{}", i))),
                ]
                .into_iter()
                .collect(),
            )
        })
        .collect();
    PaxBlock::rotate_from_rows(&rows, &names)
}

mod block_tests {
    use super::*;

    #[test]
    fn rotate_and_scan_rows() {
        let block = build_sample_block(5);
        assert_eq!(block.row_count, 5);
        let rows = block.scan_rows(&["id".to_string(), "score".to_string(), "name".to_string()]);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].key, 0);
        assert_eq!(rows[4].values[1], pks_common::value::CompactValue::I64(40));
    }

    #[test]
    fn scan_rows_projected_two_cols() {
        let block = build_sample_block(4);
        let rows = block.scan_rows_projected(&[0, 2], &["id".to_string(), "name".to_string()]);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0].field_names.as_ref(),
            &["id".to_string(), "name".to_string()]
        );
        assert_eq!(rows[0].values.len(), 2);
    }

    #[test]
    fn get_row_by_offset() {
        let block = build_sample_block(6);
        let names = std::sync::Arc::new(vec![
            "id".to_string(),
            "score".to_string(),
            "name".to_string(),
        ]);
        let row = block.get_row(3, &names).expect("offset 3 应有行");
        assert_eq!(row.key, 3);
        // 越界 offset
        assert!(block.get_row(99, &names).is_none());
    }

    #[test]
    fn get_row_projected_subset() {
        let block = build_sample_block(6);
        let proj_fields =
            std::sync::Arc::new(vec!["id".to_string(), "name".to_string()]);
        let row = block
            .get_row_projected(2, &[0, 2], &proj_fields)
            .expect("offset 2 应有行");
        assert_eq!(row.key, 2);
        // field_names 仅为投影子集（不含 score）
        assert_eq!(
            row.field_names.as_ref(),
            &["id".to_string(), "name".to_string()]
        );
        assert_eq!(row.values.len(), 2);
        // 值对应 id=2 / name=n2（score 列未被读取）
        assert_eq!(row.values[0], pks_common::value::CompactValue::I64(2));
        assert_eq!(
            row.values[1],
            pks_common::value::CompactValue::String("n2".to_string())
        );
        // 越界 offset 返回 None
        assert!(block
            .get_row_projected(99, &[0, 2], &proj_fields)
            .is_none());
    }

    #[test]
    fn column_get_compact_i64_and_str() {
        let block = build_sample_block(3);
        let id_col = &block.columns[0];
        let name_col = &block.columns[2];
        let v0 = column_get_compact(id_col, 0);
        assert_eq!(v0, pks_common::value::CompactValue::I64(0));
        let s2 = column_get_compact(name_col, 2);
        assert_eq!(
            s2,
            pks_common::value::CompactValue::String("n2".to_string())
        );
        // 越界 offset
        let _ = column_get_compact(id_col, 99);
    }

    #[test]
    fn hex_encode_smoke() {
        assert_eq!(hex_encode(&[]), "");
        assert_eq!(hex_encode(&[0xDE, 0xAD]), "dead");
        assert_eq!(hex_encode(&[0x0F, 0xF0]), "0ff0");
    }

    /// PaxTable 全链：rotate 块 + scan 路径（块与 buffer 混合行数守恒）
    #[test]
    fn pax_table_block_buffer_mixed_count() {
        use crate::pax_backend::PaxTable;
        use pks_common::storage_backend::StorageBackend;

        let entity = entity3();
        let mut t = PaxTable::new(&entity);
        let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        // 手动构造 1 个块（3 行）
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (0..3)
            .map(|i| {
                (
                    i,
                    [
                        ("id".to_string(), json!(i)),
                        ("score".to_string(), json!(i * 10)),
                        ("name".to_string(), json!(format!("n{}", i))),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect();
        let block = PaxBlock::rotate_from_rows(&rows, &names);
        t.blocks.push(block);
        t.tiered.register_hot(0, 256);
        // buffer 再写 2 行（未旋转）
        for i in 10..12 {
            let mut values = HashMap::new();
            values.insert("id".to_string(), json!(i));
            values.insert("score".to_string(), json!(i * 10));
            values.insert("name".to_string(), json!(format!("n{}", i)));
            t.insert_row(i, values);
        }
        // 计数守恒：块 3 行 + buffer 2 行 = 5
        assert_eq!(t.aggregate_count(), 5);
    }
}
