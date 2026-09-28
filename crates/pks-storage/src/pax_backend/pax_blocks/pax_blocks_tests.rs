use super::*;

/// typed_get_compact：整数族归一到 I64

#[test]

fn typed_get_compact_int_family() {
    use std::sync::Arc;

    assert_eq!(
        typed_get_compact(&TypedColumn::I8(vec![-3]), 0),
        CompactValue::I64(-3)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::I16(vec![1000]), 0),
        CompactValue::I64(1000)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::I32(std::sync::Arc::new(vec![-70000])), 0),
        CompactValue::I64(-70000)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::I64(Arc::new(vec![i64::MIN])), 0),
        CompactValue::I64(i64::MIN)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::Date(std::sync::Arc::new(vec![19000])), 0),
        CompactValue::I64(19000),
        "Date 物理整数 → I64"
    );
}

/// typed_get_compact：无符号族归一到 U64

#[test]

fn typed_get_compact_unsigned_family() {
    assert_eq!(
        typed_get_compact(&TypedColumn::U8(vec![255]), 0),
        CompactValue::U64(255)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::U16(vec![65535]), 0),
        CompactValue::U64(65535)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::U32(vec![u32::MAX]), 0),
        CompactValue::U64(u32::MAX as u64)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::U64(std::sync::Arc::new(vec![u64::MAX])), 0),
        CompactValue::U64(u64::MAX)
    );
}

/// typed_get_compact：浮点族归一到 F64（F32 widen）

#[test]

fn typed_get_compact_float_family() {
    assert_eq!(
        typed_get_compact(&TypedColumn::F32(vec![1.5]), 0),
        CompactValue::F64(1.5)
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::F64(std::sync::Arc::new(vec![0.25])), 0),
        CompactValue::F64(0.25)
    );
}

/// typed_get_compact：越界一律 Null

#[test]

fn typed_get_compact_out_of_bounds_is_null() {
    assert_eq!(
        typed_get_compact(&TypedColumn::I64(std::sync::Arc::new(vec![1])), 1),
        CompactValue::Null
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::I8(vec![]), 0),
        CompactValue::Null
    );

    assert_eq!(
        typed_get_compact(&TypedColumn::F32(vec![]), 5),
        CompactValue::Null
    );
}

/// column_get_compact：null 位图命中 + 越界

#[test]

fn column_get_compact_null_and_bounds() {
    let mut col = ColumnBlock::new();

    col.push(ColumnValue::I64(7));

    col.push(ColumnValue::Null);

    col.finalize();

    col.row_count = 2;

    assert_eq!(column_get_compact(&col, 0), CompactValue::I64(7));

    assert_eq!(
        column_get_compact(&col, 1),
        CompactValue::Null,
        "null 位图命中"
    );

    assert_eq!(
        column_get_compact(&col, 99),
        CompactValue::Null,
        "越界 Null"
    );
}

/// str_to_compact：短串 SmallStr / 长串 String 双形态

#[test]

fn str_to_compact_short_and_long() {
    let short = str_to_compact("hi");

    assert!(matches!(short, CompactValue::SmallStr(_)));

    let long = str_to_compact(&"x".repeat(64));

    assert!(matches!(long, CompactValue::String(_)));
}

/// hex_encode 已知向量

#[test]

fn hex_encode_vectors() {
    assert_eq!(hex_encode(&[]), "");

    assert_eq!(hex_encode(&[0, 15, 255]), "000fff");
}

/// PaxBlock 全链路：rotate_from_rows → scan_rows/get_row

#[test]

fn pax_block_rotate_scan_roundtrip() {
    let fields: Vec<String> = vec!["id".into(), "name".into()];

    let mk_row = |k: i64, name: &str| {
        (
            k,
            HashMap::from([
                ("id".to_string(), Value::from(k)),
                ("name".to_string(), Value::from(name)),
            ]),
        )
    };

    let rows = vec![mk_row(1, "a"), mk_row(2, "b"), mk_row(3, "c")];

    let blk = PaxBlock::rotate_from_rows(&rows, &fields);

    assert_eq!(blk.row_count, 3);

    let scanned = blk.scan_rows(&fields);

    assert_eq!(scanned.len(), 3);

    assert_eq!(scanned[0].key, 1);

    // get_row 按下标

    let field_arc: Arc<Vec<String>> = Arc::new(fields.clone());

    let r1 = blk.get_row(1, &field_arc).unwrap();

    assert_eq!(r1.key, 2);

    assert!(blk.get_row(99, &field_arc).is_none());
}

/// scan_rows_projected 投影裁剪

#[test]

fn pax_block_projected_scan() {
    let fields: Vec<String> = vec!["id".into(), "name".into(), "age".into()];

    let mk = |k: i64| {
        (
            k,
            HashMap::from([
                ("id".to_string(), Value::from(k)),
                ("name".to_string(), Value::from("n")),
                ("age".to_string(), Value::from(20)),
            ]),
        )
    };

    let rows = vec![mk(1), mk(2)];

    let blk = PaxBlock::rotate_from_rows(&rows, &fields);

    // 投影列 0(id) 与 2(age)

    let proj: Vec<String> = vec!["id".into(), "age".into()];

    let out = blk.scan_rows_projected(&[0, 2], &proj);

    assert_eq!(out.len(), 2);

    assert_eq!(out[0].field_names.as_ref(), &["id", "age"]);
}
