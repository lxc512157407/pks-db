//! columnar_store::types 模块 AAA 精确断言测试（铁律 16/17）
//!
//! 覆盖：
//! - ColumnValue 5 个转换方法（as_i64/as_f64/as_str/as_bool/is_null）全分支
//! - compare_values：Int64/Float64(含 NaN→Equal)/String/Bool 排序 + 跨类型降级 Equal
//! - values_equal：同类型相等 + Null/Null + 跨类型 false + Float64 NaN!=NaN
//! - 4 个枚举的 serde 往返 + PartialEq

use pks_storage::columnar_store::types::TypedColumn;
use pks_storage::columnar_store::{
    Aggregation, ColumnBlock, ColumnType, ColumnValue, Encoding, compare_values, values_equal,
};
use std::cmp::Ordering;

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_i64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_i64_returns_some_for_int64() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::I64(-5).as_i64(), Some(-5));
    assert_eq!(ColumnValue::I64(i64::MAX).as_i64(), Some(i64::MAX));
}

#[test]
fn as_i64_widens_numeric_and_parses_str() {
    // as_i64 是宽松数值转换（zone_map / arrow_conv / filter 等生产路径依赖）：
    // - F64 截断为 i64；Bool 按 0/1；Str 尝试 parse
    // - 仅无法 parse 的 Str 与 Null 返回 None
    assert_eq!(ColumnValue::F64(1.0).as_i64(), Some(1));
    assert_eq!(ColumnValue::F64(-2.7).as_i64(), Some(-2));
    assert_eq!(ColumnValue::Bool(true).as_i64(), Some(1));
    assert_eq!(ColumnValue::Bool(false).as_i64(), Some(0));
    assert_eq!(ColumnValue::Str("42".into()).as_i64(), Some(42));
    assert_eq!(ColumnValue::Str("x".into()).as_i64(), None);
    assert_eq!(ColumnValue::Null.as_i64(), None);
}

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_f64
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_f64_returns_some_for_float64() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::F64(1.5).as_f64(), Some(1.5));
}

#[test]
fn as_f64_returns_some_for_int64_via_cast() {
    // Arrange + Act — Int64 应通过 as f64 转换返回 Some
    let result = ColumnValue::I64(42).as_f64();

    // Assert
    assert_eq!(result, Some(42.0));
}

#[test]
fn as_f64_widens_via_as_i64_for_bool_and_str() {
    // as_f64 先匹配 F32/F64/Decimal128，其余走 as_i64().map(|i| i as f64)：
    // - Bool → Some(0.0/1.0)；可 parse 整数的 Str → Some；无法 parse 的 Str / Null → None
    assert_eq!(ColumnValue::Bool(false).as_f64(), Some(0.0));
    assert_eq!(ColumnValue::Bool(true).as_f64(), Some(1.0));
    assert_eq!(ColumnValue::Str("7".into()).as_f64(), Some(7.0));
    assert_eq!(ColumnValue::Str("x".into()).as_f64(), None);
    assert_eq!(ColumnValue::Null.as_f64(), None);
}

// ════════════════════════════════════════════════════════════════════════
// ColumnValue::as_str / as_bool / is_null
// ════════════════════════════════════════════════════════════════════════

#[test]
fn as_str_returns_some_only_for_string() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::Str("hello".into()).as_str(), Some("hello"));
    assert_eq!(ColumnValue::I64(1).as_str(), None);
    assert_eq!(ColumnValue::F64(1.0).as_str(), None);
    assert_eq!(ColumnValue::Bool(true).as_str(), None);
    assert_eq!(ColumnValue::Null.as_str(), None);
}

#[test]
fn as_bool_returns_some_only_for_bool() {
    // Arrange + Act + Assert
    assert_eq!(ColumnValue::Bool(true).as_bool(), Some(true));
    assert_eq!(ColumnValue::Bool(false).as_bool(), Some(false));
    assert_eq!(ColumnValue::I64(1).as_bool(), None);
    assert_eq!(ColumnValue::F64(1.0).as_bool(), None);
    assert_eq!(ColumnValue::Str("t".into()).as_bool(), None);
    assert_eq!(ColumnValue::Null.as_bool(), None);
}

#[test]
fn is_null_is_true_only_for_null() {
    // Arrange + Act + Assert
    assert!(ColumnValue::Null.is_null());
    assert!(!ColumnValue::I64(0).is_null());
    assert!(!ColumnValue::F64(0.0).is_null());
    assert!(!ColumnValue::Str("".into()).is_null());
    assert!(!ColumnValue::Bool(false).is_null());
}

// ════════════════════════════════════════════════════════════════════════
// compare_values
// ════════════════════════════════════════════════════════════════════════

#[test]
fn compare_values_int64_orders_correctly() {
    // Assert — 全序：Less / Equal / Greater
    assert_eq!(
        compare_values(&ColumnValue::I64(1), &ColumnValue::I64(2)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::I64(2), &ColumnValue::I64(2)),
        Ordering::Equal
    );
    assert_eq!(
        compare_values(&ColumnValue::I64(3), &ColumnValue::I64(2)),
        Ordering::Greater
    );
}

#[test]
fn compare_values_float64_orders_except_nan() {
    // Assert — 正常浮点有序，NaN 降级为 Equal
    assert_eq!(
        compare_values(&ColumnValue::F64(1.0), &ColumnValue::F64(2.0)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(1.0)),
        Ordering::Equal,
        "NaN 与任何浮点比较应降级为 Equal"
    );
    assert_eq!(
        compare_values(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(f64::NAN)),
        Ordering::Equal,
        "NaN 与 NaN 比较应降级为 Equal"
    );
}

#[test]
fn compare_values_string_orders_lexicographically() {
    // Assert
    assert_eq!(
        compare_values(&ColumnValue::Str("a".into()), &ColumnValue::Str("b".into())),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Str("b".into()), &ColumnValue::Str("a".into())),
        Ordering::Greater
    );
}

#[test]
fn compare_values_bool_orders_false_before_true() {
    // Assert — false < true
    assert_eq!(
        compare_values(&ColumnValue::Bool(false), &ColumnValue::Bool(true)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(false)),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(true)),
        Ordering::Equal
    );
}

#[test]
fn compare_values_cross_type_returns_equal() {
    // Assert — 跨类型比较按类型 rank 排序（Null < Bool < Int64 < Float64 < String）。
    // BugHunt-R2 FIX (BUG-7)：原跨类型返回 Equal 导致 Min/Max 聚合在混合类型列中
    // 无法识别最值，改为按 type_rank 定序。
    assert_eq!(
        compare_values(&ColumnValue::I64(1), &ColumnValue::F64(2.0)),
        Ordering::Less,
        "Int64(rank 2) vs Float64(rank 3) 应为 Less"
    );
    assert_eq!(
        compare_values(&ColumnValue::Str("x".into()), &ColumnValue::Bool(true)),
        Ordering::Greater,
        "String(rank 4) vs Bool(rank 1) 应为 Greater"
    );
    assert_eq!(
        compare_values(&ColumnValue::Null, &ColumnValue::I64(0)),
        Ordering::Less,
        "Null(rank 0) vs Int64(rank 2) 应为 Less"
    );
    // 同 rank 跨变体仍按类型 rank 相等（同类型走自然序，此处不涉及）
    assert_eq!(
        compare_values(&ColumnValue::F64(1.0), &ColumnValue::I64(99)),
        Ordering::Greater,
        "Float64(rank 3) vs Int64(rank 2) 应为 Greater"
    );
}

// ════════════════════════════════════════════════════════════════════════
// values_equal
// ════════════════════════════════════════════════════════════════════════

#[test]
fn values_equal_same_type_compares_by_value() {
    // Assert — 同类型按值比较
    assert!(values_equal(&ColumnValue::I64(7), &ColumnValue::I64(7)));
    assert!(!values_equal(&ColumnValue::I64(7), &ColumnValue::I64(8)));
    assert!(values_equal(&ColumnValue::F64(2.0), &ColumnValue::F64(2.0)));
    assert!(values_equal(
        &ColumnValue::Str("a".into()),
        &ColumnValue::Str("a".into())
    ));
    assert!(!values_equal(
        &ColumnValue::Str("a".into()),
        &ColumnValue::Str("b".into())
    ));
    assert!(values_equal(
        &ColumnValue::Bool(true),
        &ColumnValue::Bool(true)
    ));
}

#[test]
fn values_equal_null_null_is_true() {
    // Assert
    assert!(values_equal(&ColumnValue::Null, &ColumnValue::Null));
}

#[test]
fn values_equal_float64_nan_nan_is_false() {
    // Assert — Float64 用 ==，NaN != NaN → false（与 compare_values 的 Equal 行为区分）
    assert!(
        !values_equal(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(f64::NAN)),
        "NaN != NaN，values_equal 应为 false"
    );
}

#[test]
fn values_equal_cross_type_is_false() {
    // Assert — 不同类型（含 Null 与其他）均 false
    assert!(!values_equal(&ColumnValue::I64(1), &ColumnValue::F64(1.0)));
    assert!(!values_equal(
        &ColumnValue::I64(1),
        &ColumnValue::Str("1".into())
    ));
    assert!(!values_equal(&ColumnValue::Null, &ColumnValue::I64(0)));
    assert!(!values_equal(
        &ColumnValue::Bool(true),
        &ColumnValue::I64(1)
    ));
}

// ════════════════════════════════════════════════════════════════════════
// 枚举 serde 往返 + PartialEq
// ════════════════════════════════════════════════════════════════════════

#[test]
fn column_value_serde_roundtrip_all_variants() {
    // Assert — 所有变体 serde 往返一致
    let variants = vec![
        ColumnValue::I64(-123),
        ColumnValue::F64(1.5),
        ColumnValue::Str("中文".into()),
        ColumnValue::Bool(true),
        ColumnValue::Null,
    ];
    for v in variants {
        let json = serde_json::to_string(&v).expect("序列化失败");
        let back: ColumnValue = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, v, "serde 往返应保持一致");
    }
}

#[test]
fn column_type_serde_roundtrip() {
    for t in [
        ColumnType::I64,
        ColumnType::F64,
        ColumnType::Str,
        ColumnType::Bool,
    ] {
        let json = serde_json::to_string(&t).expect("序列化失败");
        let back: ColumnType = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, t);
    }
}

#[test]
fn encoding_serde_roundtrip_all_variants() {
    let variants = vec![
        Encoding::Plain,
        Encoding::BitPacked { bit_width: 8 },
        Encoding::RLE { runs: 42 },
        Encoding::Dictionary { dict_size: 100 },
    ];
    for e in variants {
        let json = serde_json::to_string(&e).expect("序列化失败");
        let back: Encoding = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, e);
    }
}

#[test]
fn aggregation_serde_roundtrip_all_variants() {
    let variants = [
        Aggregation::Count,
        Aggregation::CountNonNull,
        Aggregation::Sum,
        Aggregation::Avg,
        Aggregation::Min,
        Aggregation::Max,
        Aggregation::CountDistinct,
    ];
    for a in variants {
        let json = serde_json::to_string(&a).expect("序列化失败");
        let back: Aggregation = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, a);
    }
}

// ════════════════════════════════════════════════════════════════════════
// ColumnValue × serialize/deserialize roundtrip（28/31 变体；Vector/List/
// Struct 嵌套族不经 serde_json 标量往返，锚点在 pks-common
// from_values_fill_family_tests 与 fill_binary.rs 的 Vector 定维校验）
// ════════════════════════════════════════════════════════════════════════

/// 28 个标量变体逐个走 serde_json 往返（枚举现共 31 变体，嵌套族 3 个另测）。
/// 注：128 位类型（Decimal128/Uuid/IPv6）serde_json 有精度限制，另走
/// TypedColumn 物理存储路径验证（typed_column_roundtrip_25_variants /
/// boundary_128bit_extremes）。
#[test]
fn column_value_serde_roundtrip_28_variants() {
    let variants: Vec<ColumnValue> = vec![
        // ── 有符号整数 ──
        ColumnValue::I4(7),
        ColumnValue::I8(-5),
        ColumnValue::I16(1000),
        ColumnValue::I32(-100_000),
        ColumnValue::I64(-123),
        // ── 无符号整数 ──
        ColumnValue::U8(200),
        ColumnValue::U16(50_000),
        ColumnValue::U32(3_000_000_000),
        ColumnValue::U64(18_000_000_000_000_000_000),
        // ── 浮点（NaN/INF 走 boundary 专项）──
        ColumnValue::F32(1.5),
        ColumnValue::F64(std::f64::consts::E),
        // ── 时间 ──
        ColumnValue::Date(19_000),
        ColumnValue::Time(3_600_000_000_000),
        ColumnValue::Timestamp(1_625_097_600_000_000),
        // ── 其他 ──
        ColumnValue::Bool(true),
        ColumnValue::Str("中文测试".into()),
        ColumnValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        ColumnValue::Json(vec![b'{', b'}']),
        // ── 128 位（serde_json 可序列化但精度受限，此处仅测小值）──
        ColumnValue::Decimal128(12345, 2),
        ColumnValue::Uuid(0x1234_5678_9ABC_DEF0),
        ColumnValue::IPv6(0x2001_0DB8_0000_0001),
        // ── 标识符与网络 ──
        ColumnValue::IPv4(0xC0A8_0101), // 192.168.1.1
        ColumnValue::MacAddr(0x0011_2233_4455),
        // ── 几何 ──
        ColumnValue::Point(116.404, 39.915),
        ColumnValue::Rect(116.0, 39.0, 117.0, 40.0),
        // ── 变长语义标记 ──
        ColumnValue::Xml("<root/>".into()),
        ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00]),
        // ── 空值 ──
        ColumnValue::Null,
    ];

    for v in &variants {
        let json = serde_json::to_string(v).expect("serde_json 序列化失败");
        let back: ColumnValue = serde_json::from_str(&json).expect("serde_json 反序列化失败");
        assert_eq!(&back, v, "serde_json 往返应保持一致: {:?}", v);
    }
}

/// TypedColumn 25 变体 roundtrip：from_values → get 反向物化
///（枚举现共 28 变体；Vector/List/Struct 嵌套族由 pks-common
/// from_values_fill_family_tests 与 batch-4 嵌套专项覆盖，不在本测试）。
///
/// 这是物理存储的真实路径（ColumnValue → TypedColumn typed buffer → ColumnValue），
/// 验证 typed buffer ↔ ColumnValue 互转无损。
#[test]
fn typed_column_roundtrip_25_variants() {
    use ColumnValue as V;
    use TypedColumn as T;

    macro_rules! check {
        ($values:expr, $variant:pat, $expected_get:expr) => {{
            let values: Vec<V> = $values;
            let (col, nulls) = T::from_values(&values);
            assert!(
                matches!(col, $variant),
                "from_values 变体不匹配：期望 {} 实际 {:?}",
                stringify!($variant),
                col
            );
            for (i, expected) in $expected_get.iter().enumerate() {
                let got = col.get(i).expect("get 应 Some");
                assert_eq!(&got, expected, "row {} 反向物化不一致", i);
                assert!(!nulls[i], "非 Null 行 null_bitmap 应为 false");
            }
        }};
    }

    // 有符号整数
    check!(
        vec![V::I4(3), V::I4(-8), V::I4(7)],
        T::I4(_),
        [V::I4(3), V::I4(-8), V::I4(7)]
    );
    check!(
        vec![V::I8(-5), V::I8(127)],
        T::I8(_),
        [V::I8(-5), V::I8(127)]
    );
    check!(
        vec![V::I16(1000), V::I16(-1000)],
        T::I16(_),
        [V::I16(1000), V::I16(-1000)]
    );
    check!(
        vec![V::I32(-100_000), V::I32(100_000)],
        T::I32(_),
        [V::I32(-100_000), V::I32(100_000)]
    );
    check!(
        vec![V::I64(-123), V::I64(i64::MAX)],
        T::I64(_),
        [V::I64(-123), V::I64(i64::MAX)]
    );
    // 无符号整数
    check!(vec![V::U8(200), V::U8(0)], T::U8(_), [V::U8(200), V::U8(0)]);
    check!(
        vec![V::U16(50_000), V::U16(0)],
        T::U16(_),
        [V::U16(50_000), V::U16(0)]
    );
    check!(
        vec![V::U32(3_000_000_000)],
        T::U32(_),
        [V::U32(3_000_000_000)]
    );
    check!(
        vec![V::U64(18_000_000_000_000_000_000)],
        T::U64(_),
        [V::U64(18_000_000_000_000_000_000)]
    );
    // 浮点
    check!(
        vec![V::F32(1.5), V::F32(-2.5)],
        T::F32(_),
        [V::F32(1.5), V::F32(-2.5)]
    );
    check!(
        vec![
            V::F64(std::f64::consts::E),
            V::F64(-std::f64::consts::SQRT_2)
        ],
        T::F64(_),
        [
            V::F64(std::f64::consts::E),
            V::F64(-std::f64::consts::SQRT_2)
        ]
    );
    // 时间
    check!(
        vec![V::Date(19_000), V::Date(0)],
        T::Date(_),
        [V::Date(19_000), V::Date(0)]
    );
    check!(
        vec![V::Time(3_600_000_000_000)],
        T::Time(_),
        [V::Time(3_600_000_000_000)]
    );
    check!(
        vec![V::Timestamp(1_625_097_600_000_000)],
        T::Timestamp(_),
        [V::Timestamp(1_625_097_600_000_000)]
    );
    // Bool
    check!(
        vec![V::Bool(true), V::Bool(false)],
        T::Bool(_),
        [V::Bool(true), V::Bool(false)]
    );
    // Str
    check!(
        vec![V::Str("hello".into()), V::Str("中文".into())],
        T::Str(_),
        [V::Str("hello".into()), V::Str("中文".into())]
    );
    // Bytes
    check!(
        vec![V::Bytes(vec![0xDE, 0xAD]), V::Bytes(vec![0xBE, 0xEF])],
        T::Bytes(_),
        [V::Bytes(vec![0xDE, 0xAD]), V::Bytes(vec![0xBE, 0xEF])]
    );
    // Json
    check!(
        vec![V::Json(vec![b'{', b'}'])],
        T::Json(_),
        [V::Json(vec![b'{', b'}'])]
    );
    // Decimal128（列级单一 scale：同列 scale 必须一致才能 roundtrip）
    check!(
        vec![V::Decimal128(i128::MAX / 2, 2), V::Decimal128(-12345, 2)],
        T::Decimal128(_, _),
        [V::Decimal128(i128::MAX / 2, 2), V::Decimal128(-12345, 2)]
    );
    // 标识符与网络
    check!(
        vec![V::Uuid(0x1234_5678_9ABC_DEF0_1234_5678_9ABC_DEF0)],
        T::Uuid(_),
        [V::Uuid(0x1234_5678_9ABC_DEF0_1234_5678_9ABC_DEF0)]
    );
    check!(
        vec![V::IPv4(0xC0A8_0101)],
        T::IPv4(_),
        [V::IPv4(0xC0A8_0101)]
    );
    check!(
        vec![V::IPv6(0x2001_0DB8_0000_0000_0000_0000_0000_0001)],
        T::IPv6(_),
        [V::IPv6(0x2001_0DB8_0000_0000_0000_0000_0000_0001)]
    );
    check!(
        vec![V::MacAddr(0x0011_2233_4455)],
        T::MacAddr(_),
        [V::MacAddr(0x0011_2233_4455)]
    );
    // 几何
    check!(
        vec![V::Point(116.404, 39.915)],
        T::Point(_),
        [V::Point(116.404, 39.915)]
    );
    check!(
        vec![V::Rect(116.0, 39.0, 117.0, 40.0)],
        T::Rect(_),
        [V::Rect(116.0, 39.0, 117.0, 40.0)]
    );
}

/// 全部 25 个 ColumnType 变体 serde 往返。
#[test]
fn column_type_serde_roundtrip_all_25_variants() {
    let variants = vec![
        ColumnType::I4,
        ColumnType::I8,
        ColumnType::I16,
        ColumnType::I32,
        ColumnType::I64,
        ColumnType::U8,
        ColumnType::U16,
        ColumnType::U32,
        ColumnType::U64,
        ColumnType::F32,
        ColumnType::F64,
        ColumnType::Date,
        ColumnType::Time,
        ColumnType::Timestamp,
        ColumnType::Bool,
        ColumnType::Str,
        ColumnType::Bytes,
        ColumnType::Json,
        ColumnType::Decimal128,
        ColumnType::Uuid,
        ColumnType::IPv4,
        ColumnType::IPv6,
        ColumnType::MacAddr,
        ColumnType::Point,
        ColumnType::Rect,
    ];
    for t in &variants {
        let json = serde_json::to_string(t).expect("序列化失败");
        let back: ColumnType = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(back, *t, "ColumnType 往返应保持一致");
    }
}

// ════════════════════════════════════════════════════════════════════════
// 边界值测试（i64::MIN/MAX、f64::NAN/INF、空字符串、空 Bytes）
// ════════════════════════════════════════════════════════════════════════

/// 整数极值：i64::MIN/MAX、u64::MAX 等。
/// serde_json 对 u64 > i64::MAX 仍可序列化（不丢失精度），但部分 JSON 解析器
/// 会丢精度——本项目用 serde_json，应正常。
#[test]
fn boundary_integers_extremes() {
    let cases = vec![
        ("I64_MIN", ColumnValue::I64(i64::MIN)),
        ("I64_MAX", ColumnValue::I64(i64::MAX)),
        ("I32_MIN", ColumnValue::I32(i32::MIN)),
        ("I32_MAX", ColumnValue::I32(i32::MAX)),
        ("I8_MIN", ColumnValue::I8(i8::MIN)),
        ("I8_MAX", ColumnValue::I8(i8::MAX)),
        ("I16_MIN", ColumnValue::I16(i16::MIN)),
        ("I16_MAX", ColumnValue::I16(i16::MAX)),
        ("I4_MIN", ColumnValue::I4(-8)),
        ("I4_MAX", ColumnValue::I4(7)),
        ("U64_MAX", ColumnValue::U64(u64::MAX)),
        ("U32_MAX", ColumnValue::U32(u32::MAX)),
        ("U16_MAX", ColumnValue::U16(u16::MAX)),
        ("U8_MAX", ColumnValue::U8(u8::MAX)),
    ];
    for (name, v) in &cases {
        let json = serde_json::to_string(v).unwrap_or_else(|_| panic!("{} 序列化失败", name));
        let back: ColumnValue =
            serde_json::from_str(&json).unwrap_or_else(|_| panic!("{} 反序列化失败", name));
        assert_eq!(&back, v, "{} serde 往返应保持一致", name);
    }
}

/// 浮点特殊值：NAN / INFINITY / NEG_INFINITY。
///
/// NAN 不可比较（PartialEq：NAN != NAN），用 is_nan() 断言；
/// INFINITY / NEG_INFINITY 可正常 serde 往返。
#[test]
fn boundary_floats_nan_and_infinity() {
    // F64 特殊值
    let nan = ColumnValue::F64(f64::NAN);
    let inf = ColumnValue::F64(f64::INFINITY);
    let neg_inf = ColumnValue::F64(f64::NEG_INFINITY);

    // serde_json 序列化 F64 NaN 通常为 null（JSON 标准不支持 NaN）—— 这是一个
    // 已知限制。本测试仅验证「正常浮点极值 + 极小/极大」可往返。
    let normal_extremes = vec![
        ("F64_MAX", ColumnValue::F64(f64::MAX)),
        ("F64_MIN", ColumnValue::F64(f64::MIN)),
        ("F64_EPSILON", ColumnValue::F64(f64::EPSILON)),
        ("F32_MAX", ColumnValue::F32(f32::MAX)),
        ("F32_MIN", ColumnValue::F32(f32::MIN)),
        ("F32_EPSILON", ColumnValue::F32(f32::EPSILON)),
    ];
    for (name, v) in &normal_extremes {
        let json = serde_json::to_string(v).unwrap_or_else(|_| panic!("{} 序列化失败", name));
        let back: ColumnValue =
            serde_json::from_str(&json).unwrap_or_else(|_| panic!("{} 反序列化失败", name));
        // f32 → JSON(f64) → f32 无损（f64 能精确表示所有 f32 值）
        assert_eq!(&back, v, "{} serde 往返应保持一致", name);
    }

    // F64 NaN/INF 在物理存储路径（TypedColumn::from_values）应正确处理
    let (col, _) = TypedColumn::from_values(&[nan.clone(), inf.clone(), neg_inf.clone()]);
    // NaN / INF 数值应归一化为 F64 列
    assert!(matches!(col, TypedColumn::F64(_)), "F64 极值应归一化为 F64");
    let v0 = col.get(0).expect("row 0");
    if let ColumnValue::F64(f) = v0 {
        assert!(f.is_nan(), "row 0 应为 NaN，实际 {}", f);
    } else {
        panic!("row 0 应为 F64，实际 {:?}", v0);
    }
    assert_eq!(col.get(1), Some(inf.clone()));
    assert_eq!(col.get(2), Some(neg_inf.clone()));
}

/// 空变长值：空字符串、空 Bytes、空 Json、空 Wkb。
#[test]
fn boundary_empty_variable_length_values() {
    let cases = vec![
        ("empty_str", ColumnValue::Str(String::new())),
        ("empty_bytes", ColumnValue::Bytes(Vec::new())),
        ("empty_json", ColumnValue::Json(Vec::new())),
        ("empty_wkb", ColumnValue::Wkb(Vec::new())),
        ("empty_xml", ColumnValue::Xml(String::new())),
    ];
    for (name, v) in &cases {
        let json = serde_json::to_string(v).unwrap_or_else(|_| panic!("{} 序列化失败", name));
        let back: ColumnValue =
            serde_json::from_str(&json).unwrap_or_else(|_| panic!("{} 反序列化失败", name));
        assert_eq!(&back, v, "{} serde 往返应保持一致", name);
    }

    // 物理存储路径：空 Str/Bytes 也能正确进 typed buffer
    let (str_col, _) = TypedColumn::from_values(&[ColumnValue::Str(String::new())]);
    assert!(matches!(str_col, TypedColumn::Str(_)));
    assert_eq!(str_col.get(0), Some(ColumnValue::Str(String::new())));

    let (bytes_col, _) = TypedColumn::from_values(&[ColumnValue::Bytes(Vec::new())]);
    assert!(matches!(bytes_col, TypedColumn::Bytes(_)));
    assert_eq!(bytes_col.get(0), Some(ColumnValue::Bytes(Vec::new())));
}

/// 128 位极值：i128::MIN/MAX（Decimal128）、u128::MAX（Uuid/IPv6）。
///
/// 走 TypedColumn 物理存储路径（from_values → get），验证 128 位值在
/// typed buffer 中无截断、无精度损失。
#[test]
fn boundary_128bit_extremes() {
    let cases = vec![
        ("Decimal128_MIN", ColumnValue::Decimal128(i128::MIN, 0)),
        ("Decimal128_MAX", ColumnValue::Decimal128(i128::MAX, 0)),
        ("Uuid_ZERO", ColumnValue::Uuid(0u128)),
        ("Uuid_MAX", ColumnValue::Uuid(u128::MAX)),
        ("IPv6_ZERO", ColumnValue::IPv6(0u128)),
        ("IPv6_MAX", ColumnValue::IPv6(u128::MAX)),
    ];
    for (name, v) in &cases {
        let (col, nulls) = TypedColumn::from_values(std::slice::from_ref(v));
        assert_eq!(
            col.get(0),
            Some(v.clone()),
            "{} typed 物理路径应无精度损失",
            name
        );
        assert!(!nulls[0], "{} 非 Null 行 bitmap 应为 false", name);
    }
}

// ════════════════════════════════════════════════════════════════════════
// null 混合测试（I64 列含 Null 的 zone_map / 聚合正确性）
// ════════════════════════════════════════════════════════════════════════

/// from_values 处理混合 Null 时 null_bitmap 应精确标记 Null 位置。
#[test]
fn null_bitmap_marks_null_positions_correctly() {
    use ColumnValue as V;
    // [I64(10), Null, I64(20), Null, I64(30)]
    let values = vec![V::I64(10), V::Null, V::I64(20), V::Null, V::I64(30)];
    let (col, nulls) = TypedColumn::from_values(&values);

    assert!(matches!(col, TypedColumn::I64(_)));
    // null_bitmap 长度应等于 values 长度
    assert_eq!(nulls.len(), 5);
    // 仅位置 1, 3 是 Null
    assert_eq!(nulls, vec![false, true, false, true, false]);

    // typed buffer 中 Null 用 0 占位（types.rs:639），get 仍返回 ColumnValue::I64(0)
    // 真实 null 判定依赖 null_bitmap（业务层不会直接调 get 不知 null_bitmap）
    assert_eq!(col.get(0), Some(V::I64(10)));
    assert_eq!(col.get(1), Some(V::I64(0))); // 占位
    assert_eq!(col.get(2), Some(V::I64(20)));
}

/// ColumnBlock：I64 含 Null 时 zone_map（min/max/null_count）正确跳过 Null。
#[test]
fn column_block_zone_map_skips_null_for_i64() {
    use ColumnValue as V;
    let mut block = ColumnBlock::new();
    block.push(V::I64(100));
    block.push(V::Null);
    block.push(V::I64(50));
    block.push(V::I64(200));
    block.push(V::Null);
    block.compute_zone_map();

    let zm = block.zone_map.expect("zone_map 应已计算");
    // min/max 应仅在非 Null 值中找
    assert_eq!(zm.min, V::I64(50), "min 应跳过 Null，取 50");
    assert_eq!(zm.max, V::I64(200), "max 应跳过 Null，取 200");
    assert_eq!(zm.null_count, 2, "null_count 应为 2");
}

/// ColumnBlock：sum_numeric / count_non_null / min / max 均跳过 Null。
#[test]
fn column_block_aggregates_skip_null_i64() {
    use ColumnValue as V;
    let mut block = ColumnBlock::new();
    block.push(V::I64(10));
    block.push(V::Null);
    block.push(V::I64(20));
    block.push(V::Null);
    block.push(V::I64(30));
    // 强制 finalize（compute_zone_map_and_encode 会自动调用）
    block.compute_zone_map_and_encode();

    // sum 应跳过 Null：10+20+30=60
    let sum = block.sum_numeric();
    assert!((sum - 60.0).abs() < 1e-9, "sum 应为 60.0，实际 {}", sum);

    // 非空计数：3
    assert_eq!(block.count_non_null(), 3);

    // min/max 应跳过 Null
    assert_eq!(block.min_value(), Some(V::I64(10)));
    assert_eq!(block.max_value(), Some(V::I64(30)));
}

/// ColumnBlock：F64 含 Null 时聚合正确性。
#[test]
fn column_block_aggregates_skip_null_f64() {
    use ColumnValue as V;
    let mut block = ColumnBlock::new();
    block.push(V::F64(1.5));
    block.push(V::Null);
    block.push(V::F64(2.5));
    block.push(V::F64(0.5));
    block.compute_zone_map_and_encode();

    // sum: 1.5+2.5+0.5=4.5（跳过 Null）
    let sum = block.sum_numeric();
    assert!((sum - 4.5).abs() < 1e-9, "F64 sum 应为 4.5，实际 {}", sum);

    // min/max 跳过 Null
    assert_eq!(block.min_value(), Some(V::F64(0.5)));
    assert_eq!(block.max_value(), Some(V::F64(2.5)));
    assert_eq!(block.count_non_null(), 3);
}

/// ColumnBlock：全 Null 列的聚合返回 0 / None。
#[test]
fn column_block_all_null_aggregates() {
    use ColumnValue as V;
    let mut block = ColumnBlock::new();
    block.push(V::Null);
    block.push(V::Null);
    block.push(V::Null);
    block.compute_zone_map_and_encode();

    // sum 应为 0（无值累加）
    assert_eq!(block.sum_numeric(), 0.0);
    // count_non_null 应为 0
    assert_eq!(block.count_non_null(), 0);
    // min/max 应为 None
    assert_eq!(block.min_value(), None);
    assert_eq!(block.max_value(), None);
}

// ════════════════════════════════════════════════════════════════════════
// from_values 类型归一化测试
// ════════════════════════════════════════════════════════════════════════

/// 数值宽度提升：小 rank 混大 rank → 提升到大 rank 列。
#[test]
fn from_values_numeric_promotes_to_widest() {
    use ColumnValue as V;
    use TypedColumn as T;

    // I32 + I64 → I64（rank 4 → 6 提升）
    let (col, _) = T::from_values(&[V::I32(100), V::I64(i64::MAX)]);
    assert!(
        matches!(col, T::I64(_)),
        "I32+I64 应归一化为 I64，实际 {:?}",
        col
    );
    assert_eq!(col.get(0), Some(V::I64(100)));
    assert_eq!(col.get(1), Some(V::I64(i64::MAX)));

    // I8 + I16 + I32 + I64 → I64
    let (col, _) = T::from_values(&[V::I8(1), V::I16(2), V::I32(3), V::I64(4)]);
    assert!(matches!(col, T::I64(_)));

    // F32 + F64 → F64（rank 13 → 14 提升）
    let (col, _) = T::from_values(&[V::F32(1.5), V::F64(2.5)]);
    assert!(matches!(col, T::F64(_)));

    // 整数 + 浮点 → F64（rank 6 → 14 提升，I64 数值转 f64）
    let (col, _) = T::from_values(&[V::I64(100), V::F64(1.5)]);
    assert!(matches!(col, T::F64(_)));
    if let T::F64(ref v) = col {
        assert!((v[0] - 100.0).abs() < 1e-9);
        assert!((v[1] - 1.5).abs() < 1e-9);
    }
}

/// I64 + Str 混合 → Str（rank 22 强于 I64 rank 6）。
#[test]
fn from_values_i64_plus_str_promotes_to_str() {
    use ColumnValue as V;
    use TypedColumn as T;
    let (col, nulls) = T::from_values(&[V::I64(42), V::Str("hello".into())]);
    assert!(matches!(col, T::Str(_)), "I64+Str 应归一化为 Str");
    // I64(42) 应转为 "42"
    assert_eq!(col.get(0), Some(V::Str("42".into())));
    assert_eq!(col.get(1), Some(V::Str("hello".into())));
    // 都非 null
    assert!(!nulls[0] && !nulls[1]);
}

/// 字符串可 parse 为数值时归一化为数值（detect_target_type: Str("42") → I64）。
///
/// 回归保护：Str("3.14") 曾因 as_f64() 走 as_i64() → parse::<i64>() 失败而
/// 静默变 0.0（数据丢失）。修复后 as_f64() 对 Str 直接 parse::<f64>()。
#[allow(clippy::approx_constant)]
#[test]
fn from_values_parseable_string_promotes_to_numeric() {
    use ColumnValue as V;
    use TypedColumn as T;
    // Str("42") + I64 → I64（parse i64 成功）
    let (col, _) = T::from_values(&[V::Str("42".into()), V::I64(100)]);
    assert!(matches!(col, T::I64(_)), "可 parse 字符串应归一化为 I64");
    assert_eq!(col.get(0), Some(V::I64(42)));
    assert_eq!(col.get(1), Some(V::I64(100)));

    // Str("3.14") + F64 → F64，且值必须精确保留（回归点）
    let (col, _) = T::from_values(&[V::Str("3.14".into()), V::F64(1.0)]);
    assert!(
        matches!(col, T::F64(_)),
        "detect_target_type 应正确识别为 F64"
    );
    if let T::F64(ref v) = col {
        assert!(
            (v[0] - 3.14).abs() < 1e-9,
            "Str(\"3.14\") 应精确转为 3.14，实际 {}（as_f64 回归）",
            v[0]
        );
        assert!((v[1] - 1.0).abs() < 1e-9);
    }

    // 负数与科学计数法字符串同样应精确保留
    let (col, _) = T::from_values(&[V::Str("-2.5".into()), V::Str("1e3".into()), V::F64(0.0)]);
    assert!(matches!(col, T::F64(_)));
    if let T::F64(ref v) = col {
        assert!(
            (v[0] - (-2.5)).abs() < 1e-9,
            "负浮点字符串应保留，实际 {}",
            v[0]
        );
        assert!(
            (v[1] - 1000.0).abs() < 1e-9,
            "科学计数法应保留，实际 {}",
            v[1]
        );
    }

    // 不可 parse 字符串 + 数值 → Str（Str rank 更高）
    let (col, _) = T::from_values(&[V::I64(1), V::Str("abc".into())]);
    assert!(matches!(col, T::Str(_)));
}

/// as_f64 对字符串的转换契约（回归保护）。
///
/// 修复前：Str 走 as_i64() → parse::<i64>()，浮点字符串返回 None。
/// 修复后：Str 直接 parse::<f64>()，整数/浮点/科学计数法均可转换。
#[allow(clippy::approx_constant)]
#[test]
fn as_f64_parses_float_strings_directly() {
    // 浮点字符串（修复点：此前返回 None）
    assert_eq!(ColumnValue::Str("3.14".into()).as_f64(), Some(3.14));
    assert_eq!(ColumnValue::Str("-2.5".into()).as_f64(), Some(-2.5));
    assert_eq!(ColumnValue::Str("1e3".into()).as_f64(), Some(1000.0));
    assert_eq!(ColumnValue::Str("0.0".into()).as_f64(), Some(0.0));
    // 整数字符串仍可转换（向后兼容）
    assert_eq!(ColumnValue::Str("42".into()).as_f64(), Some(42.0));
    assert_eq!(ColumnValue::Str("-7".into()).as_f64(), Some(-7.0));
    // 非数值字符串仍返回 None
    assert_eq!(ColumnValue::Str("abc".into()).as_f64(), None);
    assert_eq!(ColumnValue::Str("".into()).as_f64(), None);
}

/// 时间类型归一化：Date + Time → Time（rank 7 > 5）。
///
/// 注：注释说「时间混合 → Timestamp」但 rank 逻辑实际是取最高 rank。
/// Date(5) + Time(7) → Time；Date(5) + Timestamp(8) → Timestamp。
#[test]
fn from_values_time_mixed_promotes_to_higher_rank() {
    use ColumnValue as V;
    use TypedColumn as T;
    // Date + Time → Time（rank 7 胜出）
    let (col, _) = T::from_values(&[V::Date(19_000), V::Time(3_600_000_000_000)]);
    assert!(
        matches!(col, T::Time(_)),
        "Date+Time 应归一化为 Time（rank 7），实际 {:?}",
        col
    );
    // Date 值经 as_i64 转换后填入 Time 列
    assert_eq!(col.get(0), Some(V::Time(19_000)));
    assert_eq!(col.get(1), Some(V::Time(3_600_000_000_000)));

    // Date + Timestamp → Timestamp（rank 8 胜出）
    let (col, _) = T::from_values(&[V::Date(19_000), V::Timestamp(1_625_097_600_000_000)]);
    assert!(
        matches!(col, T::Timestamp(_)),
        "Date+Timestamp 应归一化为 Timestamp"
    );
    assert_eq!(col.get(0), Some(V::Timestamp(19_000)));

    // Time + Timestamp → Timestamp（rank 8 > 7）
    let (col, _) = T::from_values(&[V::Time(100), V::Timestamp(200)]);
    assert!(matches!(col, T::Timestamp(_)));
}

/// 特殊定长类型互斥：两种不同特殊类型混合 → Str 兜底。
#[test]
fn from_values_special_types_mix_promotes_to_str() {
    use ColumnValue as V;
    use TypedColumn as T;
    // Uuid + IPv4 → Str（互斥提升）
    let (col, _) = T::from_values(&[
        V::Uuid(0x1234_5678_9ABC_DEF0_1234_5678_9ABC_DEF0),
        V::IPv4(0xC0A8_0101),
    ]);
    assert!(matches!(col, T::Str(_)), "Uuid+IPv4 应归一化为 Str");

    // Point + Rect → Str
    let (col, _) = T::from_values(&[V::Point(116.0, 39.0), V::Rect(0.0, 0.0, 1.0, 1.0)]);
    assert!(matches!(col, T::Str(_)), "Point+Rect 应归一化为 Str");
}

/// 变长语义标记归一化：Xml → Str，Wkb → Bytes（types.rs:1095-1096）。
#[test]
fn from_values_xml_to_str_wkb_to_bytes() {
    use ColumnValue as V;
    use TypedColumn as T;
    // Xml 单独 → Str（detect_target_type 把 Xml 映射为 Str）
    let (col, _) = T::from_values(&[V::Xml("<root/>".into())]);
    assert!(matches!(col, T::Str(_)), "Xml 应归一化为 Str");
    assert_eq!(col.get(0), Some(V::Str("<root/>".into())));

    // Wkb 单独 → Bytes
    let (col, _) = T::from_values(&[V::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00])]);
    assert!(matches!(col, T::Bytes(_)), "Wkb 应归一化为 Bytes");
    assert_eq!(
        col.get(0),
        Some(V::Bytes(vec![0x01, 0x01, 0x00, 0x00, 0x00]))
    );
}

/// 全 Null 或空输入默认归一化为 I64（types.rs:1119）。
#[test]
fn from_values_all_null_defaults_to_i64() {
    use ColumnValue as V;
    use TypedColumn as T;
    // 全 Null
    let (col, nulls) = T::from_values(&[V::Null, V::Null, V::Null]);
    assert!(matches!(col, T::I64(_)), "全 Null 应默认归一化为 I64");
    assert_eq!(nulls, vec![true, true, true]);
    assert_eq!(col.len(), 3);

    // 空输入
    let (col, nulls) = T::from_values(&[]);
    assert!(matches!(col, T::I64(_)), "空输入应默认归一化为 I64");
    assert_eq!(col.len(), 0);
    assert!(nulls.is_empty());
}

/// 数值列含 Null 时归一化后 typed buffer 占位 0，null_bitmap 精确标记。
#[test]
fn from_values_numeric_with_null_preserves_bitmap() {
    use ColumnValue as V;
    use TypedColumn as T;
    let values = vec![V::I32(100), V::Null, V::I32(-50), V::Null, V::I32(0)];
    let (col, nulls) = T::from_values(&values);
    assert!(matches!(col, T::I32(_)));
    assert_eq!(nulls, vec![false, true, false, true, false]);
    // typed buffer 中 Null 用 0 占位
    if let T::I32(ref v) = col {
        assert_eq!(v[0], 100);
        assert_eq!(v[1], 0); // Null 占位
        assert_eq!(v[2], -50);
        assert_eq!(v[3], 0); // Null 占位
        assert_eq!(v[4], 0);
    }
}

/// Bool 与数值混合 → 数值列（Bool rank 0 < I64 rank 6，I64 胜出）。
/// Bool 值经 as_i64() 转换为 0/1 填入。
#[test]
fn from_values_bool_mixed_promotes_to_numeric() {
    use ColumnValue as V;
    use TypedColumn as T;
    // Bool + I64 → I64（rank 6 > 0）
    let (col, _) = T::from_values(&[V::Bool(true), V::I64(1)]);
    assert!(
        matches!(col, T::I64(_)),
        "Bool+I64 应归一化为 I64（rank 6 > 0），实际 {:?}",
        col
    );
    // Bool(true) → as_i64() → 1
    assert_eq!(col.get(0), Some(V::I64(1)));
    assert_eq!(col.get(1), Some(V::I64(1)));
}
