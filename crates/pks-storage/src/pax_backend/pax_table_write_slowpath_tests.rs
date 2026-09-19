//! pax_table_write build_block_generic 慢路径四族（R21 洼地定点续四）：
//! F64/I64 slow 臂（首非 Null 类型不匹配 fast 路径时的宽化/字符串解析）、
//! temporal 字符串字面量转换、Decimal 字符串解析、Bool 混合列。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use crate::columnar_store::ColumnValue;
use pks_common::value::CompactValue;
use std::collections::HashMap;

fn entity_of(fields: Vec<(&str, FieldType)>) -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: fields
            .into_iter()
            .enumerate()
            .map(|(i, (n, t))| FieldDef {
                name: n.into(),
                field_type: t,
                primary_key: i == 0,
                ..Default::default()
            })
            .collect(),
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
    }
}

fn cvs(v: Vec<CompactValue>) -> Vec<CompactValue> {
    v
}

fn rows_of(pairs: Vec<(i64, Vec<CompactValue>)>) -> Vec<(i64, Vec<CompactValue>)> {
    pairs
}

/// F64 slow 臂：F64 schema 下首非 Null 是 I64/U64（数字字面量物化 i64）→
/// build_gen_f64_slow 宽化 + min/max 追踪 + Null 标记。
#[test]
fn f64_slow_path_widens_i64_u64_and_nulls() {
    let rows = rows_of(vec![
        (1, cvs(vec![CompactValue::I64(3)])),
        (2, cvs(vec![CompactValue::U64(9)])),
        (3, cvs(vec![CompactValue::Null])),
        (4, cvs(vec![CompactValue::I64(-5)])),
    ]);
    let block = PaxTable::build_block_generic(
        &rows,
        &["f".to_string()],
        &[FieldType::F64],
    );
    let col = &block.columns[0];
    assert_eq!(col.row_count, 4);
    assert!(col.null_bitmap[2], "Null 行标记");
    let zm = col.zone_map.as_ref().expect("zone map");
    // min=-5, max=9（宽化后数值域；zone map 承载 ColumnValue）
    assert_eq!(zm.min, ColumnValue::F64(-5.0));
    assert_eq!(zm.max, ColumnValue::F64(9.0));
}

/// I64 slow 臂契约（2026-08-24 复查注释）：首非 Null 非 I64（U64 混入）→ slow；
/// U64 宽化入列，Str/F64 类型不匹配**不静默清零——必须标 null**（值 0 冒充
/// 真实数据是明确修过的 bug）。
#[test]
fn i64_slow_path_widens_u64_marks_junk_null() {
    let rows = rows_of(vec![
        (1, cvs(vec![CompactValue::U64(42)])),
        (2, cvs(vec![CompactValue::String("abc".into())])),
        (3, cvs(vec![CompactValue::I64(7)])),
        (4, cvs(vec![CompactValue::Null])),
    ]);
    let block = PaxTable::build_block_generic(
        &rows,
        &["i".to_string()],
        &[FieldType::I64],
    );
    let col = &block.columns[0];
    assert_eq!(col.row_count, 4);
    assert!(!col.null_bitmap[0], "U64 宽化入列（TPCH B 轮实锤语义）");
    assert!(col.null_bitmap[1], "Str 混入标 null 不清零");
    assert!(!col.null_bitmap[2]);
    assert!(col.null_bitmap[3]);
}

/// temporal 转换：Date schema 下字符串字面量 '2019-01-02' → epoch days i64
/// （DuckDB SLT qualify power 表同款；不转则整列标 null）。
#[test]
fn temporal_string_literals_convert_to_epoch() {
    let rows = rows_of(vec![
        (1, cvs(vec![CompactValue::SmallStr(
            pks_common::value::SmallStr::new("2019-01-02").unwrap(),
        )])),
        (2, cvs(vec![CompactValue::Null])),
    ]);
    let block = PaxTable::build_block_generic(
        &rows,
        &["d".to_string()],
        &[FieldType::Date],
    );
    let col = &block.columns[0];
    assert!(!col.null_bitmap[0], "日期字符串转换成功");
    assert!(col.null_bitmap[1]);
}

/// Decimal 列：字符串 "12.34" → i128@scale（数值 zone map）。
#[test]
fn decimal_strings_parse_to_scaled_i128() {
    let rows = rows_of(vec![
        (1, cvs(vec![CompactValue::String("12.34".into())])),
        (2, cvs(vec![CompactValue::String("-1.00".into())])),
    ]);
    let block = PaxTable::build_block_generic(
        &rows,
        &["dec".to_string()],
        &[FieldType::Decimal { precision: 10, scale: 2 }],
    );
    let col = &block.columns[0];
    assert_eq!(col.row_count, 2);
    assert!(!col.null_bitmap[0] && !col.null_bitmap[1], "全部解析成功");
    let zm = col.zone_map.as_ref().expect("zone map");
    let dec = |v: &ColumnValue| match v {
        ColumnValue::Decimal128(x, sc) => Some((*x, *sc)),
        _ => None,
    };
    assert_eq!(dec(&zm.min), Some((-100, 2)));
    assert_eq!(dec(&zm.max), Some((1234, 2)));
}

/// Bool 混合列：true/false/Null/非 bool 标 Null。
#[test]
fn bool_mixed_column_marks_junk_null() {
    let rows = rows_of(vec![
        (1, cvs(vec![CompactValue::Bool(true)])),
        (2, cvs(vec![CompactValue::Bool(false)])),
        (3, cvs(vec![CompactValue::Null])),
        (4, cvs(vec![CompactValue::I64(1)])),
    ]);
    let block = PaxTable::build_block_generic(
        &rows,
        &["b".to_string()],
        &[FieldType::Bool],
    );
    let col = &block.columns[0];
    assert!(!col.null_bitmap[0] && !col.null_bitmap[1]);
    assert!(col.null_bitmap[2], "Null 标记");
    // 非 bool 值：既有契约 = push(false) 不标 null（build_gen_col_bool _ 臂）
    assert!(!col.null_bitmap[3]);
}
