use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{CompactValue, Row};
use datafusion::arrow::array::Array;
use std::sync::Arc;

fn demo_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn row(key: i64, field_names: Arc<Vec<String>>, values: Vec<CompactValue>) -> Row {
    Row {
    system_values: std::collections::HashMap::new(),
        key,
        field_names,
        values: smallvec::SmallVec::from_vec(values),
    }
}

fn small_str(s: &str) -> CompactValue {
    CompactValue::SmallStr(crate::storage::pks_backend::types::SmallStr::new(s).unwrap())
}

#[test]
fn builds_schema_from_entity() {
    let entity = demo_entity();
    let schema = entity_to_arrow_schema(&entity);
    assert_eq!(schema.fields().len(), 3);
    assert_eq!(schema.field(0).data_type(), &DataType::Int64);
    assert_eq!(schema.field(2).data_type(), &DataType::Utf8);
}

#[test]
fn converts_rows_to_batch_with_nulls() {
    let entity = demo_entity();
    let names = Arc::new(vec!["id".into(), "age".into(), "name".into()]);
    let rows = vec![
        row(
            1,
            Arc::clone(&names),
            vec![
                CompactValue::I64(1),
                CompactValue::I64(30),
                small_str("Alice"),
            ],
        ),
        row(
            2,
            Arc::clone(&names),
            vec![
                CompactValue::I64(2),
                CompactValue::Null, // null → Arrow null
                small_str("Bob"),
            ],
        ),
    ];
    let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
    assert_eq!(batch.num_rows(), 2);
    assert_eq!(batch.num_columns(), 3);
    // age 列第 2 行应为 null
    let age = batch
        .column(1)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    assert_eq!(age.value(0), 30);
    // arrow 55：通过 nulls() 取 NullBuffer 判空
    assert!(age.nulls().map(|n| n.is_null(1)).unwrap_or(false));
}

#[test]
fn empty_rows_produces_zero_row_batch() {
    let entity = demo_entity();
    let batch = rows_to_record_batch(&[], &entity.fields).unwrap();
    assert_eq!(batch.num_rows(), 0);
    assert_eq!(batch.num_columns(), 3);
}

#[test]
fn missing_field_becomes_null_column() {
    // EntityDef 有 3 字段，但行里只有 2 字段 → 缺失列全 null
    let entity = demo_entity();
    let names = Arc::new(vec!["id".into(), "age".into()]);
    let rows = vec![row(
        1,
        names,
        vec![CompactValue::I64(1), CompactValue::I64(30)],
    )];
    let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
    let name_col = batch
        .column(2)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert!(name_col.nulls().map(|n| n.is_null(0)).unwrap_or(false));
}

// ── Decimal 解析/格式化单元测试 ──────────────────────────────

#[test]
fn parse_decimal_basic_with_fraction() {
    // "1234.56" scale=2 → 123456
    assert_eq!(parse_decimal_to_i128("1234.56", 2), Some(123456));
}

#[test]
fn parse_decimal_no_fraction_pads_zeros() {
    // "1234" scale=2 → 123400（末尾补 2 个 0）
    assert_eq!(parse_decimal_to_i128("1234", 2), Some(123400));
}

#[test]
fn parse_decimal_fraction_too_short_pads() {
    // "12.3" scale=2 → 1230（小数位不足，右补 0）
    assert_eq!(parse_decimal_to_i128("12.3", 2), Some(1230));
}

#[test]
fn parse_decimal_fraction_too_long_truncates() {
    // "12.345" scale=2 → 1234（截断超出部分）
    assert_eq!(parse_decimal_to_i128("12.345", 2), Some(1234));
}

#[test]
fn parse_decimal_negative() {
    // "-12.30" scale=2 → -1230
    assert_eq!(parse_decimal_to_i128("-12.30", 2), Some(-1230));
}

#[test]
fn parse_decimal_positive_sign() {
    // "+12.30" scale=2 → 1230
    assert_eq!(parse_decimal_to_i128("+12.30", 2), Some(1230));
}

#[test]
fn parse_decimal_scale_zero() {
    // scale=0 时纯整数
    assert_eq!(parse_decimal_to_i128("99999", 0), Some(99999));
    assert_eq!(parse_decimal_to_i128("-99999", 0), Some(-99999));
}

#[test]
fn parse_decimal_empty_returns_none() {
    assert_eq!(parse_decimal_to_i128("", 2), None);
    assert_eq!(parse_decimal_to_i128("   ", 2), None);
}

#[test]
fn parse_decimal_just_dot_returns_none() {
    assert_eq!(parse_decimal_to_i128(".", 2), None);
}

#[test]
fn parse_decimal_leading_dot() {
    // ".50" scale=2 → 50
    assert_eq!(parse_decimal_to_i128(".50", 2), Some(50));
    // ".5" scale=2 → 50（补 0）
    assert_eq!(parse_decimal_to_i128(".5", 2), Some(50));
}

#[test]
fn parse_decimal_trailing_dot() {
    // "1234." scale=2 → 123400
    assert_eq!(parse_decimal_to_i128("1234.", 2), Some(123400));
}

#[test]
fn parse_decimal_invalid_chars_returns_none() {
    assert_eq!(parse_decimal_to_i128("abc", 2), None);
    assert_eq!(parse_decimal_to_i128("12.3.4", 2), None);
}

#[test]
fn parse_decimal_tpch_typical_values() {
    // TPC-H 典型金融值
    assert_eq!(parse_decimal_to_i128("4567.89", 2), Some(456789));
    assert_eq!(parse_decimal_to_i128("0.05", 2), Some(5));
    assert_eq!(parse_decimal_to_i128("1000000.00", 2), Some(100000000));
    assert_eq!(parse_decimal_to_i128("0.00", 2), Some(0));
}

#[test]
fn format_decimal_roundtrip() {
    // parse → format 往返保持可读值
    let cases = &[
        ("1234.56", 2),
        ("1234.00", 2),
        ("0.05", 2),
        ("-12.30", 2),
        ("1000000.00", 2),
    ];
    for (input, scale) in cases {
        let raw = parse_decimal_to_i128(input, *scale).unwrap();
        let formatted = format_decimal_from_i128(raw, *scale as i8);
        assert_eq!(&formatted, input, "roundtrip failed: {} → {} → {}", input, raw, formatted);
    }
}

#[test]
fn format_decimal_scale_zero() {
    assert_eq!(format_decimal_from_i128(99999, 0), "99999");
    assert_eq!(format_decimal_from_i128(-99999, 0), "-99999");
}

#[test]
fn decimal_column_builds_correct_arrow_array() {
    // 端到端：CompactValue::String → Decimal128Array（验证 build_column 不再 panic/mismatch）
    let ft = FieldType::Decimal {
        precision: 15,
        scale: 2,
    };
    let v0 = CompactValue::String("1234.56".into());
    let v1 = CompactValue::String("0.05".into());
    let v3 = CompactValue::String("-99.99".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v0), Some(&v1), None, Some(&v3)];
    let arr = build_column(&ft, &values);
    let decimal_arr = arr
        .as_any()
        .downcast_ref::<Decimal128Array>()
        .expect("应为 Decimal128Array");
    assert_eq!(decimal_arr.value(0), 123456);
    assert_eq!(decimal_arr.value(1), 5);
    assert!(decimal_arr.is_null(2));
    assert_eq!(decimal_arr.value(3), -9999);
}
