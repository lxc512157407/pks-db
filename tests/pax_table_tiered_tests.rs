//! storage::pax_backend::pax_table_tiered estimate_block_size 测试（铁律 16/17/29）。
//!
//! 覆盖 `PaxTable::estimate_block_size`（纯算术：列数据 + keys + deleted 字节数累加）。
//! 背景：该模块 4 个方法中仅 estimate_block_size 为纯函数（其余与 TieredStore 状态耦合），
//! 此前零覆盖（26.97% 为全局批测量假象）。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：缺失块返回 0）。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::{PaxBlock, PaxTable};
use serde_json::json;
use std::collections::HashMap;

/// 构造含指定字段的 EntityDef（字段类型 I64，可空，非主键）。
fn entity_with_fields(fields: &[&str]) -> EntityDef {
    EntityDef {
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
    }
}

/// 不存在的 block_idx 返回 0（无 panic）。
#[test]
fn estimate_block_size_missing_block_returns_zero() {
    // Arrange — 空 PaxTable（无 blocks）
    let table = PaxTable::new(&entity_with_fields(&["age"]));

    // Act / Assert
    assert_eq!(table.estimate_block_size(0), 0, "空表 block 0 应返回 0");
    assert_eq!(table.estimate_block_size(999), 0, "越界 idx 应返回 0");
}

/// PaxBlock::new(2) 空块：2 列固定开销（各 64B）+ deleted 数组（BLOCK_SIZE=1024）。
#[test]
fn estimate_block_size_empty_new_block_overhead() {
    // Arrange
    let mut table = PaxTable::new(&entity_with_fields(&["a", "b"]));
    table.blocks.push(PaxBlock::new(2));

    // Act / Assert — 列 2*(0*12+0+64)=128，keys 0，deleted BLOCK_SIZE=1024
    assert_eq!(table.estimate_block_size(0), 128 + 0 + 1024);
}

/// rotate_from_rows 单行单列：1 列 1 行 + 1 key + 1 deleted。
#[test]
fn estimate_block_size_rotated_single_row() {
    // Arrange
    let mut table = PaxTable::new(&entity_with_fields(&["age"]));
    let rows = vec![(1_i64, HashMap::from([("age".to_string(), json!(30))]))];
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&rows, &["age".to_string()]));

    // Act / Assert — 列 1*12+1+64=77，keys 1*8=8，deleted 1
    assert_eq!(table.estimate_block_size(0), 77 + 8 + 1);
}

/// 多列多行字节数按公式精确累加。
#[test]
fn estimate_block_size_multi_row_multi_column() {
    // Arrange — 2 列 × 2 行
    let mut table = PaxTable::new(&entity_with_fields(&["a", "b"]));
    let rows = vec![
        (
            1_i64,
            HashMap::from([
                ("a".to_string(), json!(1)),
                ("b".to_string(), json!(2)),
            ]),
        ),
        (
            2_i64,
            HashMap::from([
                ("a".to_string(), json!(3)),
                ("b".to_string(), json!(4)),
            ]),
        ),
    ];
    table.blocks.push(PaxBlock::rotate_from_rows(
        &rows,
        &["a".to_string(), "b".to_string()],
    ));

    // Act / Assert — 2 列各 2 行：2*(2*12+2+64)=180，keys 2*8=16，deleted 2
    assert_eq!(table.estimate_block_size(0), 180 + 16 + 2);
}

/// 多块时按 block_idx 正确索引（其他块不影响）。
#[test]
fn estimate_block_size_indexes_correct_block() {
    // Arrange — 仅 push block 0（单列单行），block 1 不存在
    let mut table = PaxTable::new(&entity_with_fields(&["a"]));
    let rows0 = vec![(1_i64, HashMap::from([("a".to_string(), json!(1))]))];
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&rows0, &["a".to_string()]));

    // Act / Assert — block 1 未 push 返回 0；block 0 单列单行正确计算
    assert_eq!(table.estimate_block_size(1), 0, "block 1 未 push 应返回 0");
    assert_eq!(table.estimate_block_size(0), 77 + 8 + 1, "block 0 应正确计算");
}
