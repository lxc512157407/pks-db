//! pax_backend::mod_helpers GPU 行组装辅助单元测试（铁律 16：pub(crate)/私有 src/ 内嵌）。
//!
//! 覆盖 locate_row / assemble_row / build_rows_from_gpu_indices / collect_column_f64。
//! 这些函数为 GPU 扫描准备数据，本身纯内存操作（不依赖 GPU），却 0% 覆盖——真缺口。
//! 经 super::PaxBackend 访问 pub(crate)/私有关联函数，零可见性改动。

use super::PaxBackend;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pax_backend::{PaxBlock, PaxTable};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 构造含单 block（指定行）的 PaxTable。
fn table_with_rows(fields: &[&str], rows: &[(i64, Vec<Value>)]) -> PaxTable {
    let entity = EntityDef {
        table_name: "t".to_string(),
        fields: fields
            .iter()
            .map(|name| FieldDef {
                name: name.to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let mut table = PaxTable::new(&entity);
    let field_names: Vec<String> = fields.iter().map(|s| s.to_string()).collect();
    let hm_rows: Vec<(i64, HashMap<String, Value>)> = rows
        .iter()
        .map(|(k, vals)| {
            let mut m = HashMap::new();
            for (i, f) in fields.iter().enumerate() {
                m.insert(f.to_string(), vals[i].clone());
            }
            (*k, m)
        })
        .collect();
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&hm_rows, &field_names));
    table
}

// ===== locate_row =====

/// 全局行索引 0 → (block 0, offset 0)。
#[test]
fn locate_row_first_index_returns_first_block_offset_zero() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    assert_eq!(PaxBackend::locate_row(&table, 0), Some((0, 0)));
    assert_eq!(PaxBackend::locate_row(&table, 1), Some((0, 1)));
}

/// 越界索引返回 None。
#[test]
fn locate_row_out_of_range_returns_none() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)])]);

    assert_eq!(
        PaxBackend::locate_row(&table, 1),
        None,
        "仅 1 行，索引 1 越界"
    );
    assert_eq!(PaxBackend::locate_row(&table, 100), None);
}

/// 多 block 时跨块定位。
#[test]
fn locate_row_spans_multiple_blocks() {
    let mut table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);
    // 再 push 一个 1 行的 block
    let rows2: Vec<(i64, HashMap<String, Value>)> =
        vec![(3, HashMap::from([("x".to_string(), json!(30))]))];
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&rows2, &["x".to_string()]));

    // block 0 有 2 行，block 1 有 1 行
    assert_eq!(
        PaxBackend::locate_row(&table, 2),
        Some((1, 0)),
        "索引 2 应在 block 1 offset 0"
    );
}

// ===== assemble_row =====

/// 从 block 组装正确的字段。
#[test]
fn assemble_row_builds_fields_from_block() {
    let table = table_with_rows(&["a", "b"], &[(5, vec![json!(10), json!(20)])]);
    let block = &table.blocks[0];

    let row = PaxBackend::assemble_row(block, 0, &table.field_names, 2);

    assert_eq!(row.key, 5);
    let map = row.into_hashmap();
    assert_eq!(map.get("a"), Some(&json!(10)));
    assert_eq!(map.get("b"), Some(&json!(20)));
}

/// num_fields 超过实际列数时，多余字段填 Null。
#[test]
fn assemble_row_missing_column_fills_null() {
    // block 只有 1 列，但按 2 字段组装
    let table = table_with_rows(&["a"], &[(1, vec![json!(10)])]);
    let block = &table.blocks[0];
    let field_names: Vec<String> = vec!["a".to_string(), "b".to_string()];

    let row = PaxBackend::assemble_row(block, 0, &field_names, 2);

    let map = row.into_hashmap();
    assert_eq!(map.get("a"), Some(&json!(10)));
    assert_eq!(map.get("b"), Some(&Value::Null), "缺失列 b 应填 Null");
}

// ===== build_rows_from_gpu_indices =====

/// 返回索引对应的行。
#[test]
fn build_rows_returns_matching_rows() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 1]);

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key, 1);
    assert_eq!(rows[1].key, 2);
}

/// 越界行索引被跳过。
#[test]
fn build_rows_skips_out_of_range_indices() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)])]);

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 99]);

    assert_eq!(rows.len(), 1, "索引 99 越界应跳过，仅返回 1 行");
    assert_eq!(rows[0].key, 1);
}

/// 已删除行被跳过。
#[test]
fn build_rows_skips_deleted_rows() {
    let mut table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);
    table.blocks[0].deleted[0] = true; // 标记 row 0 已删除

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 1]);

    assert_eq!(rows.len(), 1, "已删除的 row 0 应跳过");
    assert_eq!(rows[0].key, 2);
}

// ===== collect_column_f64 =====

/// 收集指定列所有 f64 值。
#[test]
fn collect_column_f64_gathers_all_values() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    let values = PaxBackend::collect_column_f64(&table, 0, 4);

    assert_eq!(values.len(), 2);
    assert!(values.contains(&10.0));
    assert!(values.contains(&20.0));
}
