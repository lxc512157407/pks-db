use super::*;

use std::collections::HashMap;

fn cols(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]

fn typed_get_compact_int_family() {
    let d = TypedColumn::I64(std::sync::Arc::new(vec![1, -2, i64::MAX]));

    assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(1));

    assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(-2));

    assert_eq!(typed_get_compact(&d, 3), CompactValue::Null, "越界 Null");

    let d = TypedColumn::I32(std::sync::Arc::new(vec![7, -7]));

    assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(7));

    assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(-7));

    let d = TypedColumn::I16(vec![300, -300]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(300));

    let d = TypedColumn::I8(vec![-128, 127]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(-128));

    assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(127));
}

#[test]

fn typed_get_compact_uint_family_to_u64() {
    let d = TypedColumn::U8(vec![0, 255]);

    assert_eq!(typed_get_compact(&d, 1), CompactValue::U64(255));

    let d = TypedColumn::U16(vec![65535]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(65535));

    let d = TypedColumn::U32(vec![u32::MAX]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(u32::MAX as u64));

    let d = TypedColumn::U64(std::sync::Arc::new(vec![u64::MAX]));

    assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(u64::MAX));
}

#[test]

fn typed_get_compact_i4_nibble_packing() {
    // I4：半字节打包，每字节 2 值（-8..7）；row 偶数在高 nibble

    let (d, _nulls) = TypedColumn::from_values(&[
        ColumnValue::I64(1),
        ColumnValue::I64(2),
        ColumnValue::I64(-3),
        ColumnValue::I64(7),
    ]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(1));

    assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(2));

    assert_eq!(typed_get_compact(&d, 2), CompactValue::I64(-3));

    assert_eq!(typed_get_compact(&d, 3), CompactValue::I64(7));

    assert_eq!(typed_get_compact(&d, 4), CompactValue::Null, "越界");
}

#[test]

fn typed_get_compact_float_temporal_bool_str() {
    let d = TypedColumn::F64(std::sync::Arc::new(vec![2.5]));

    assert_eq!(typed_get_compact(&d, 0), CompactValue::F64(2.5));

    let d = TypedColumn::F32(vec![1.5]);

    assert_eq!(typed_get_compact(&d, 0), CompactValue::F64(1.5));

    let d = TypedColumn::Bool(std::sync::Arc::new(vec![true, false]));

    assert_eq!(typed_get_compact(&d, 0), CompactValue::Bool(true));

    let d = TypedColumn::Date(std::sync::Arc::new(vec![100]));

    assert_eq!(
        typed_get_compact(&d, 0),
        CompactValue::I64(100),
        "Date 物理整型归 I64"
    );
}

#[test]

fn column_get_compact_null_bitmap_priority() {
    // null 位图优先于 typed 值（null 行即使 buffer 有值也返 Null）

    let mut col = ColumnBlock::new();

    col.push(ColumnValue::I64(42));

    col.push(ColumnValue::Null); // 第二行 null（push 自维护 null_bitmap）

    col.finalize();

    assert_eq!(column_get_compact(&col, 0), CompactValue::I64(42));

    assert_eq!(
        column_get_compact(&col, 1),
        CompactValue::Null,
        "null 位图优先"
    );

    assert_eq!(
        column_get_compact(&col, 99),
        CompactValue::Null,
        "offset 越界"
    );
}

#[test]

fn rotate_from_rows_full_lifecycle() {
    let names = cols(&["id", "name"]);

    let mut r1 = HashMap::new();

    r1.insert("id".to_string(), serde_json::json!(1));

    r1.insert("name".to_string(), serde_json::json!("alice"));

    let mut r2 = HashMap::new();

    r2.insert("id".to_string(), serde_json::json!(2));

    r2.insert("name".to_string(), serde_json::Value::Null);

    let b = PaxBlock::rotate_from_rows(&[(1, r1), (2, r2)], &names);

    assert_eq!(b.row_count, 2);

    assert_eq!(b.keys, vec![1, 2]);

    assert!(b.deleted.iter().take(2).all(|d| !d), "旋转块无删除");

    assert!(b.bloom.is_some(), "旋转带 bloom");

    // 名字列 zone_map 已算（finalize 后）

    assert!(b.columns[1].zone_map.is_some());

    // scan_rows 往返

    let back = b.scan_rows(&names);

    assert_eq!(back.len(), 2);

    assert_eq!(back[0].values[1].to_json_value().as_str(), Some("alice"));

    assert_eq!(back[1].values[1], CompactValue::Null);
}

#[test]

fn rotate_from_rows_missing_field_becomes_null() {
    let names = cols(&["a", "b"]);

    let mut r = HashMap::new();

    r.insert("a".to_string(), serde_json::json!(10)); // 缺 b

    let b = PaxBlock::rotate_from_rows(&[(1, r)], &names);

    let back = b.scan_rows(&names);

    assert_eq!(back[0].values[0].to_json_value().as_i64(), Some(10));

    assert_eq!(back[0].values[1], CompactValue::Null, "缺字段 Null");
}

#[test]

fn scan_rows_projected_subset_order() {
    let names = cols(&["x", "y", "z"]);

    let mut r1 = HashMap::new();

    r1.insert("x".to_string(), serde_json::json!(1));

    r1.insert("y".to_string(), serde_json::json!(2));

    r1.insert("z".to_string(), serde_json::json!(3));

    let b = PaxBlock::rotate_from_rows(&[(1, r1)], &names);

    // 投影 [z, x]：顺序按 col_indices

    let proj_fields = cols(&["z", "x"]);

    let rows = b.scan_rows_projected(&[2, 0], &proj_fields);

    assert_eq!(rows.len(), 1);

    assert_eq!(
        rows[0].values[0].to_json_value().as_i64(),
        Some(3),
        "z 在前"
    );

    assert_eq!(
        rows[0].values[1].to_json_value().as_i64(),
        Some(1),
        "x 在后"
    );
}

#[test]

fn scan_rows_skips_deleted() {
    let names = cols(&["v"]);

    let mut r = HashMap::new();

    r.insert("v".to_string(), serde_json::json!(9));

    let mut b = PaxBlock::rotate_from_rows(&[(1, r.clone()), (2, r)], &names);

    b.deleted[0] = true;

    let back = b.scan_rows(&names);

    assert_eq!(back.len(), 1, "删除行不回");

    assert_eq!(back[0].key, 2);
}

#[test]

fn get_row_in_bounds_and_out() {
    let names = cols(&["v"]);

    let mut r1 = HashMap::new();

    r1.insert("v".to_string(), serde_json::json!(11));

    let mut r2 = HashMap::new();

    r2.insert("v".to_string(), serde_json::json!(22));

    let b = PaxBlock::rotate_from_rows(&[(1, r1), (2, r2)], &names);

    let names_arc = std::sync::Arc::new(names);

    assert_eq!(b.get_row(1, &names_arc).unwrap().key, 2);

    assert!(b.get_row(2, &names_arc).is_none(), "越界 None");

    assert!(b.get_row(0, &names_arc).is_some());
}

#[test]

fn new_block_zeroed_state() {
    let b = PaxBlock::new(3);

    assert_eq!(b.row_count, 0);

    assert_eq!(b.columns.len(), 3);

    assert!(b.keys.is_empty());

    assert!(!b.evicted);

    assert!(b.bloom.is_none());
}
