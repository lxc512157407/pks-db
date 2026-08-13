//! 类型系统测试覆盖
//!
//! 覆盖范围（对应 todo 任务4）：
//! 1. 28 变体 ColumnValue × from_values → get roundtrip
//! 2. 边界值（i64::MIN/MAX、f64::NAN/INF、空字符串、空 Bytes）
//! 3. null 混合（I64 列含 Null 的 zone_map / null_bitmap 正确性）
//! 4. from_values 类型归一化（I64+I32 → I64、I64+Str 混合 → Str、特殊类型互斥 → Str）

use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::types::{ColumnValue, TypedColumn};

// ========================================================================
// 1. 28 变体 roundtrip：from_values → get 每行值应与输入一致
// ========================================================================

#[test]
fn roundtrip_i4() {
    // I4 rank=1 < I64 rank=6，单类型列归一化到 I64（更宽）
    let vals = vec![ColumnValue::I4(-8), ColumnValue::I4(0), ColumnValue::I4(7)];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_i8() {
    // I8 rank=2 < I64 rank=6，归一化到 I64
    let vals = vec![
        ColumnValue::I8(-128),
        ColumnValue::I8(0),
        ColumnValue::I8(127),
    ];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_i16() {
    // I16 rank=3 < I64 rank=6，归一化到 I64
    let vals = vec![
        ColumnValue::I16(-32768),
        ColumnValue::I16(0),
        ColumnValue::I16(32767),
    ];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_i32() {
    // I32 rank=4 < I64 rank=6，归一化到 I64
    let vals = vec![
        ColumnValue::I32(i32::MIN),
        ColumnValue::I32(0),
        ColumnValue::I32(i32::MAX),
    ];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_i64() {
    let vals = vec![
        ColumnValue::I64(i64::MIN),
        ColumnValue::I64(0),
        ColumnValue::I64(i64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_u8() {
    let vals = vec![
        ColumnValue::U8(0),
        ColumnValue::U8(128),
        ColumnValue::U8(255),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_u16() {
    let vals = vec![
        ColumnValue::U16(0),
        ColumnValue::U16(u16::MAX / 2),
        ColumnValue::U16(u16::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_u32() {
    let vals = vec![
        ColumnValue::U32(0),
        ColumnValue::U32(u32::MAX / 2),
        ColumnValue::U32(u32::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_u64() {
    let vals = vec![
        ColumnValue::U64(0),
        ColumnValue::U64(u64::MAX / 2),
        ColumnValue::U64(u64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_f32() {
    let vals = vec![
        ColumnValue::F32(f32::MIN_POSITIVE),
        ColumnValue::F32(0.0),
        ColumnValue::F32(f32::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_f64() {
    let vals = vec![
        ColumnValue::F64(f64::MIN_POSITIVE),
        ColumnValue::F64(0.0),
        ColumnValue::F64(f64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_date() {
    // Date rank=5 < I64 rank=6，归一化到 I64
    let vals = vec![
        ColumnValue::Date(i32::MIN),
        ColumnValue::Date(0),
        ColumnValue::Date(i32::MAX),
    ];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_time() {
    let vals = vec![
        ColumnValue::Time(0),
        ColumnValue::Time(86_399_999_999_999),
        ColumnValue::Time(i64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_timestamp() {
    let vals = vec![
        ColumnValue::Timestamp(0),
        ColumnValue::Timestamp(1_700_000_000_000_000),
        ColumnValue::Timestamp(i64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_bool() {
    // Bool rank=0 < I64 rank=6，归一化到 I64（false→0, true→1）
    let vals = vec![ColumnValue::Bool(false), ColumnValue::Bool(true)];
    assert_roundtrip_widened(&vals);
}

#[test]
fn roundtrip_str() {
    let vals = vec![
        ColumnValue::Str(String::new()),
        ColumnValue::Str("hello".into()),
        ColumnValue::Str("中文测试".into()),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_bytes() {
    let vals = vec![
        ColumnValue::Bytes(vec![]),
        ColumnValue::Bytes(vec![0x00, 0xFF]),
        ColumnValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_json() {
    let vals = vec![
        ColumnValue::Json(vec![]),
        ColumnValue::Json(b"{\"k\":1}".to_vec()),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_decimal128() {
    let vals = vec![
        ColumnValue::Decimal128(0),
        ColumnValue::Decimal128(-1),
        ColumnValue::Decimal128(i128::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_uuid() {
    let vals = vec![ColumnValue::Uuid(0), ColumnValue::Uuid(u128::MAX)];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_ipv4() {
    let vals = vec![
        ColumnValue::IPv4(0),
        ColumnValue::IPv4(0x7F000001),
        ColumnValue::IPv4(u32::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_ipv6() {
    let vals = vec![ColumnValue::IPv6(0), ColumnValue::IPv6(u128::MAX)];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_macaddr() {
    let vals = vec![
        ColumnValue::MacAddr(0),
        ColumnValue::MacAddr(0xAABBCCDDEEFF),
        ColumnValue::MacAddr(u64::MAX),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_point() {
    let vals = vec![
        ColumnValue::Point(0.0, 0.0),
        ColumnValue::Point(116.404, 39.915),
        ColumnValue::Point(-180.0, -90.0),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_rect() {
    let vals = vec![
        ColumnValue::Rect(0.0, 0.0, 1.0, 1.0),
        ColumnValue::Rect(116.3, 39.8, 116.5, 40.0),
        ColumnValue::Rect(-180.0, -90.0, 180.0, 90.0),
    ];
    assert_roundtrip(&vals);
}

#[test]
fn roundtrip_xml() {
    // Xml 归一化到 Str，get 返回 Str（物理层无 Xml 变体）
    let vals = vec![
        ColumnValue::Xml("<a/>".into()),
        ColumnValue::Xml("<root>val</root>".into()),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    // Xml 归一化后应为 Str 列
    assert!(matches!(col, TypedColumn::Str(_)), "Xml 应归一化到 Str");
    // 值应保留
    for (i, v) in vals.iter().enumerate() {
        let got = col.get(i).unwrap();
        assert_eq!(got, ColumnValue::Str(v.as_str().unwrap().to_string()));
    }
}

#[test]
fn roundtrip_wkb() {
    // Wkb 归一化到 Bytes，get 返回 Bytes（物理层无 Wkb 变体）
    let vals = vec![
        ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00]),
        ColumnValue::Wkb(vec![]),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::Bytes(_)), "Wkb 应归一化到 Bytes");
    for (i, v) in vals.iter().enumerate() {
        let got = col.get(i).unwrap();
        assert_eq!(got, ColumnValue::Bytes(v.as_bytes().unwrap().to_vec()));
    }
}

#[test]
fn roundtrip_null() {
    // 纯 Null 列默认归一化为 I64
    let vals = vec![ColumnValue::Null, ColumnValue::Null];
    let (col, nulls) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::I64(_)));
    assert!(
        nulls.iter().all(|&n| n),
        "全 Null 列 null_bitmap 应全为 true"
    );
}

/// 通用 roundtrip 断言：from_values → get 每行应与输入相等
fn assert_roundtrip(vals: &[ColumnValue]) {
    let (col, _) = TypedColumn::from_values(vals);
    assert_eq!(col.len(), vals.len(), "TypedColumn::len 与输入不一致");
    for (i, expected) in vals.iter().enumerate() {
        let got = col.get(i).expect("get 不应返回 None");
        assert_eq!(
            &got, expected,
            "第 {} 行 roundtrip 失败: got={:?} expected={:?}",
            i, got, expected
        );
    }
}

/// 窄整数 → I64 归一化 roundtrip：值语义保留（通过 as_i64 比较），类型变体提升到 I64
fn assert_roundtrip_widened(vals: &[ColumnValue]) {
    let (col, _) = TypedColumn::from_values(vals);
    assert!(matches!(col, TypedColumn::I64(_)), "窄整数列应归一化到 I64");
    assert_eq!(col.len(), vals.len());
    for (i, expected) in vals.iter().enumerate() {
        let got = col.get(i).expect("get 不应返回 None");
        assert_eq!(
            got.as_i64(),
            expected.as_i64(),
            "第 {} 行 widened roundtrip 值不一致: got={:?} expected={:?}",
            i,
            got,
            expected
        );
    }
}

// ========================================================================
// 2. 边界值测试
// ========================================================================

#[test]
fn boundary_i64_min_max() {
    let vals = vec![
        ColumnValue::I64(i64::MIN),
        ColumnValue::I64(0),
        ColumnValue::I64(i64::MAX),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    let slice = col.as_i64_slice().expect("I64 列应有 i64 slice");
    assert_eq!(slice, &[i64::MIN, 0, i64::MAX]);
}

#[test]
fn boundary_f64_nan_inf() {
    // NaN 不等于自身，需特殊处理
    let vals = vec![
        ColumnValue::F64(f64::NAN),
        ColumnValue::F64(f64::INFINITY),
        ColumnValue::F64(f64::NEG_INFINITY),
        ColumnValue::F64(0.0),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    let slice = col.as_f64_slice().expect("F64 列应有 f64 slice");
    assert!(slice[0].is_nan(), "NaN 应保留");
    assert_eq!(slice[1], f64::INFINITY);
    assert_eq!(slice[2], f64::NEG_INFINITY);
    assert_eq!(slice[3], 0.0);
}

#[test]
fn boundary_empty_str() {
    let vals = vec![
        ColumnValue::Str(String::new()),
        ColumnValue::Str("x".into()),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    assert_eq!(col.get(0).unwrap(), ColumnValue::Str(String::new()));
    assert_eq!(col.get(1).unwrap(), ColumnValue::Str("x".into()));
}

#[test]
fn boundary_empty_bytes() {
    let vals = vec![ColumnValue::Bytes(vec![]), ColumnValue::Bytes(vec![1, 2])];
    let (col, _) = TypedColumn::from_values(&vals);
    assert_eq!(col.get(0).unwrap(), ColumnValue::Bytes(vec![]));
    assert_eq!(col.get(1).unwrap(), ColumnValue::Bytes(vec![1, 2]));
}

#[test]
fn boundary_u64_max_not_truncated() {
    // U64::MAX 超过 i64::MAX，as_i64 返回 None，from_values 应走 U64 路径而非 I64
    let vals = vec![ColumnValue::U64(u64::MAX)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::U64(_)),
        "U64::MAX 应归一化为 U64 列，不应降级"
    );
    assert_eq!(col.get(0).unwrap(), ColumnValue::U64(u64::MAX));
}

// ========================================================================
// 3. null 混合测试（I64 列含 Null 值的 null_bitmap / zone_map 正确性）
// ========================================================================

#[test]
fn null_mixed_i64_bitmap_correct() {
    // I64 列第 1、3 行为 Null
    let vals = vec![
        ColumnValue::I64(10),
        ColumnValue::Null,
        ColumnValue::I64(30),
        ColumnValue::Null,
        ColumnValue::I64(50),
    ];
    let (col, nulls) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::I64(_)));
    assert_eq!(nulls, vec![false, true, false, true, false]);

    // Null 位用 0 占位，但 null_bitmap 标记为 true
    let slice = col.as_i64_slice().unwrap();
    assert_eq!(slice.len(), 5);
    // 非 null 行的值正确
    assert_eq!(slice[0], 10);
    assert_eq!(slice[2], 30);
    assert_eq!(slice[4], 50);
}

#[test]
fn null_mixed_zone_map_correct() {
    // ColumnBlock.push 路径下的 null 混合 + zone_map
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(100));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(200));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(50));
    block.finalize();
    block.compute_zone_map();

    let zm = block.zone_map.as_ref().expect("zone_map 应存在");
    // min/max 应忽略 Null
    assert_eq!(zm.min, ColumnValue::I64(50));
    assert_eq!(zm.max, ColumnValue::I64(200));
    assert_eq!(zm.null_count, 2);
    assert_eq!(zm.distinct_count, 3); // 100, 200, 50
}

#[test]
fn null_mixed_count_non_null() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(1));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(2));
    block.finalize();
    assert_eq!(block.count_non_null(), 2);
    assert_eq!(block.row_count, 3);
}

#[test]
fn null_mixed_aggregate_sum() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(10));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(20));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(30));
    block.finalize();
    // sum 应忽略 null 行
    assert_eq!(block.sum_numeric(), 60.0);
}

#[test]
fn all_null_column_defaults_to_i64() {
    let vals = vec![ColumnValue::Null, ColumnValue::Null, ColumnValue::Null];
    let (col, nulls) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::I64(_)), "全 Null 列默认 I64");
    assert!(nulls.iter().all(|&n| n));
}

// ========================================================================
// 4. from_values 类型归一化测试
// ========================================================================

#[test]
fn normalize_i32_i64_to_i64() {
    // I32 + I64 混合 → I64（widen）
    let vals = vec![ColumnValue::I32(100), ColumnValue::I64(i64::MAX)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::I64(_)),
        "I32+I64 混合应归一化为 I64"
    );
    assert_eq!(col.get(0).unwrap(), ColumnValue::I64(100));
    assert_eq!(col.get(1).unwrap(), ColumnValue::I64(i64::MAX));
}

#[test]
fn normalize_i8_i16_i32_to_i64() {
    // I8+I16+I32 混合，所有 rank < I64(6)，归一化到默认 I64
    let vals = vec![ColumnValue::I8(1), ColumnValue::I16(2), ColumnValue::I32(3)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::I64(_)),
        "I8+I16+I32 混合应归一化为 I64（默认最宽）"
    );
    assert_eq!(col.get(0).unwrap().as_i64(), Some(1));
    assert_eq!(col.get(1).unwrap().as_i64(), Some(2));
    assert_eq!(col.get(2).unwrap().as_i64(), Some(3));
}

#[test]
fn normalize_int_float_to_f64() {
    // I64 + F64 混合 → F64
    let vals = vec![ColumnValue::I64(1), ColumnValue::F64(2.5)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::F64(_)),
        "I64+F64 混合应归一化为 F64"
    );
}

#[test]
fn normalize_i64_str_numeric_to_i64() {
    // 数值字符串 parse 成功 → 保持 I64
    let vals = vec![ColumnValue::I64(1), ColumnValue::Str("42".into())];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::I64(_)),
        "I64 + 数值字符串应归一化为 I64"
    );
    assert_eq!(col.get(1).unwrap(), ColumnValue::I64(42));
}

#[test]
fn normalize_i64_str_nonnumeric_to_str() {
    // I64 + 非数值字符串 → Str（保底）
    let vals = vec![ColumnValue::I64(1), ColumnValue::Str("hello".into())];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::Str(_)),
        "I64 + 非数值字符串应归一化为 Str"
    );
}

#[test]
fn normalize_special_types_mutually_exclusive_to_str() {
    // 两种不同特殊类型（Uuid + IPv4）混合 → Str（保底）
    let vals = vec![ColumnValue::Uuid(1), ColumnValue::IPv4(0x7F000001)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::Str(_)),
        "Uuid+IPv4 混合应归一化为 Str"
    );
}

#[test]
fn normalize_same_special_type_preserved() {
    // 同种特殊类型保持
    let vals = vec![ColumnValue::Uuid(1), ColumnValue::Uuid(2)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::Uuid(_)), "Uuid+Uuid 应保持 Uuid");
}

#[test]
fn normalize_empty_defaults_to_i64() {
    let vals: Vec<ColumnValue> = vec![];
    let (col, nulls) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::I64(_)), "空输入默认 I64");
    assert!(nulls.is_empty());
}

#[test]
fn normalize_i4_packing() {
    // I4 rank=1 < I64 rank=6，单类型 I4 列归一化到 I64（值语义保留）
    let vals = vec![ColumnValue::I4(-8), ColumnValue::I4(7), ColumnValue::I4(0)];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(
        matches!(col, TypedColumn::I64(_)),
        "I4 单类型列归一化到 I64"
    );
    assert_eq!(col.len(), 3);
    // 值语义保留
    assert_eq!(col.get(0).unwrap().as_i64(), Some(-8));
    assert_eq!(col.get(1).unwrap().as_i64(), Some(7));
    assert_eq!(col.get(2).unwrap().as_i64(), Some(0));
}

#[test]
fn normalize_i4_even_packing() {
    // I4 偶数个值，同样归一化到 I64
    let vals = vec![
        ColumnValue::I4(-8),
        ColumnValue::I4(7),
        ColumnValue::I4(-1),
        ColumnValue::I4(3),
    ];
    let (col, _) = TypedColumn::from_values(&vals);
    assert!(matches!(col, TypedColumn::I64(_)));
    assert_eq!(col.len(), 4);
    for (i, v) in vals.iter().enumerate() {
        assert_eq!(col.get(i).unwrap().as_i64(), v.as_i64());
    }
}
