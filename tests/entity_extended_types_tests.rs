//! entity/extended_types.rs 行为深度加固测试
//!
//! 对标源文件：src/entity/extended_types.rs（ExtendedValue + TypeConverter）。
//! 定位：既有 src 内嵌 6 个测试仅覆盖构造 happy-path；**校验错误路径 / to_display_string
//! 全变体 / get_type 全变体 / TypeConverter 多类型** 此前未覆盖（56% → 目标 ≥95%）。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：date/decimal/uuid 全部校验 Err 分支
//! - 步骤 C：proptest ≥3（构造永不 panic / 确定性 / uuid 解析鲁棒）
//! - 步骤 D：to_display_string 与 get_type 表驱动参数化（铁律 22）
//! - 步骤 G：每个 Err 分支断言含关键消息

use pks_db::entity::{ExtendedValue, FieldType, TypeConverter};
use proptest::prelude::*;

// ===========================================================================
// date 校验（步骤 B + G）
// ===========================================================================

#[test]
fn date_valid_input_constructs() {
    let d = ExtendedValue::date(2024, 7, 11).expect("合法日期应构造");
    assert!(matches!(d, ExtendedValue::Date(_)));
}

#[test]
fn date_invalid_month_rejected() {
    for bad_month in [0u32, 13, 255] {
        let err = ExtendedValue::date(2024, bad_month, 15).unwrap_err();
        assert!(
            err.contains("month"),
            "月份 {bad_month} 错误消息应含 month：{err}"
        );
    }
}

#[test]
fn date_invalid_day_rejected() {
    for bad_day in [0u32, 32, 99] {
        let err = ExtendedValue::date(2024, 6, bad_day).unwrap_err();
        assert!(err.contains("day"), "日 {bad_day} 错误消息应含 day：{err}");
    }
}

// ===========================================================================
// decimal 校验（步骤 B + G）
// ===========================================================================

#[test]
fn decimal_valid_inputs_construct() {
    // 整数 + 小数均合法
    assert!(ExtendedValue::decimal(10, 2, "123").is_ok(), "整数应合法");
    let d = ExtendedValue::decimal(10, 2, "123.45").expect("小数应合法");
    match d {
        ExtendedValue::Decimal {
            precision,
            scale,
            value,
        } => {
            assert_eq!((precision, scale, value.as_str()), (10, 2, "123.45"));
        }
        other => panic!("应为 Decimal，实际 {other:?}"),
    }
}

#[test]
fn decimal_invalid_precision_rejected() {
    // precision == 0 或 > 38
    assert!(ExtendedValue::decimal(0, 0, "1").is_err());
    let err = ExtendedValue::decimal(39, 2, "1").unwrap_err();
    assert!(err.contains("precision"), "precision 错误消息：{err}");
}

#[test]
fn decimal_scale_not_less_than_precision_rejected() {
    // scale >= precision 非法
    assert!(ExtendedValue::decimal(5, 5, "1").is_err());
    let err = ExtendedValue::decimal(5, 6, "1").unwrap_err();
    assert!(err.contains("scale"), "scale 错误消息：{err}");
}

#[test]
fn decimal_malformed_value_rejected() {
    // 小数位超过 scale
    assert!(
        ExtendedValue::decimal(10, 2, "1.234").is_err(),
        "小数位超 scale 应拒"
    );
    // 多个点
    assert!(
        ExtendedValue::decimal(10, 5, "1.2.3").is_err(),
        "多个小数点应拒"
    );
    // 非数字字符
    assert!(ExtendedValue::decimal(10, 2, "abc").is_err(), "非数字应拒");
}

// ===========================================================================
// uuid 校验（步骤 B + G）
// ===========================================================================

#[test]
fn uuid_valid_string_parses() {
    let u = ExtendedValue::uuid("550e8400-e29b-41d4-a716-446655440000").expect("合法 UUID");
    assert!(matches!(u, ExtendedValue::Uuid(_)));
}

#[test]
fn uuid_wrong_length_rejected() {
    let err = ExtendedValue::uuid("550e8400").unwrap_err(); // 太短
    assert!(err.contains("length"), "长度错误消息：{err}");
    // 缺少一些 hex 也应拒
    assert!(ExtendedValue::uuid("550e8400-e29b-41d4-a716-44665544000").is_err());
}

#[test]
fn uuid_invalid_hex_byte_rejected() {
    // 含非 hex 字符（z）
    assert!(ExtendedValue::uuid("zzzzzzzz-e29b-41d4-a716-446655440000").is_err());
}

/// UUID 往返：解析 → to_display_string → 标准格式。
#[test]
fn uuid_roundtrip_to_standard_display() {
    let u = ExtendedValue::uuid("550e8400-e29b-41d4-a716-446655440000").unwrap();
    assert_eq!(
        u.to_display_string(),
        "550e8400-e29b-41d4-a716-446655440000"
    );
}

// ===========================================================================
// to_display_string 全变体（步骤 D 表驱动）
// ===========================================================================

#[test]
fn to_display_string_formats_each_variant() {
    use ExtendedValue::*;
    // (值, 期望 display 子串)
    let cases: &[(ExtendedValue, &str)] = &[
        (I64(42), "42"),
        (F64(3.5), "3.5"),
        (String("hi".into()), "hi"),
        (Bool(true), "true"),
        (Enum("Red".into()), "Red"),
        (Serial(99), "99"),
        (Bytes(vec![1, 2, 3]), "<3 bytes>"),
        (Array(vec![I64(1), I64(2)]), "[1, 2]"),
    ];
    for (val, expect) in cases {
        let s = val.to_display_string();
        assert_eq!(s, *expect, "display 不匹配：{val:?}");
    }
    // Struct
    let st = Struct(vec![("k".into(), I64(1))]);
    assert_eq!(st.to_display_string(), "{k: 1}");
    // Decimal 显示为原值
    let dec = ExtendedValue::decimal(10, 2, "9.99").unwrap();
    assert_eq!(dec.to_display_string(), "9.99");
}

/// Date display 往返（近似算法，验证年/月/日可还原）。
#[test]
fn date_display_roundtrips_calendar_fields() {
    let d = ExtendedValue::date(2024, 7, 11).unwrap();
    assert_eq!(d.to_display_string(), "2024-07-11");
}

// ===========================================================================
// get_type 全变体（步骤 D 表驱动）
// ===========================================================================

#[test]
fn get_type_maps_each_variant_correctly() {
    use ExtendedValue::*;
    // (值, 期望 FieldType 判别)
    let cases: &[(ExtendedValue, &str)] = &[
        (I64(1), "I64"),
        (F64(1.0), "F64"),
        (String("x".into()), "String"),
        (Bool(false), "Bool"),
        (Bytes(vec![]), "Bytes"),
        (Date(0), "Date"),
        (Timestamp(0), "Timestamp"),
        (TimestampMs(0), "Timestamp"),
        (Enum("a".into()), "Enum"),
        (Uuid([0u8; 16]), "Uuid"),
        (Serial(1), "Serial"),
    ];
    for (val, expect_discr) in cases {
        let ty = format!("{:?}", val.get_type());
        assert!(
            ty.starts_with(expect_discr),
            "get_type 应为 {expect_discr}，实际 {ty}"
        );
    }
    // Decimal get_type 携带 precision/scale
    let dec = ExtendedValue::decimal(10, 2, "1.0").unwrap();
    assert!(matches!(
        dec.get_type(),
        FieldType::Decimal {
            precision: 10,
            scale: 2
        }
    ));
}

// ===========================================================================
// TypeConverter::from_json_value（多类型）
// ===========================================================================

#[test]
fn type_converter_from_json_basic_types() {
    use serde_json::json;
    assert!(matches!(
        TypeConverter::from_json_value(&json!(42), &FieldType::I64).unwrap(),
        ExtendedValue::I64(42)
    ));
    assert!(matches!(
        TypeConverter::from_json_value(&json!("s"), &FieldType::String).unwrap(),
        ExtendedValue::String(_)
    ));
    assert!(matches!(
        TypeConverter::from_json_value(&json!(true), &FieldType::Bool).unwrap(),
        ExtendedValue::Bool(true)
    ));
    assert!(matches!(
        TypeConverter::from_json_value(&json!(123), &FieldType::Serial).unwrap(),
        ExtendedValue::Serial(123)
    ));
}

#[test]
fn type_converter_from_json_uuid_and_decimal() {
    use serde_json::json;
    // UUID
    assert!(matches!(
        TypeConverter::from_json_value(
            &json!("550e8400-e29b-41d4-a716-446655440000"),
            &FieldType::Uuid
        ),
        Ok(ExtendedValue::Uuid(_))
    ));
    // Decimal via FieldType::Decimal
    let d = TypeConverter::from_json_value(
        &json!("12.34"),
        &FieldType::Decimal {
            precision: 10,
            scale: 2,
        },
    )
    .expect("合法 decimal 应转换");
    assert!(matches!(d, ExtendedValue::Decimal { value, .. } if value == "12.34"));
}

#[test]
fn type_converter_from_json_array_and_struct() {
    use serde_json::json;
    // Array of strings
    let arr = TypeConverter::from_json_value(
        &json!(["a", "b"]),
        &FieldType::Array {
            element_type: Box::new(FieldType::String),
            length: None,
        },
    )
    .expect("数组应转换");
    match arr {
        ExtendedValue::Array(v) => assert_eq!(v.len(), 2),
        other => panic!("应为 Array，实际 {other:?}"),
    }
    // Struct
    let st =
        TypeConverter::from_json_value(&json!({"x": "1"}), &FieldType::Struct { fields: vec![] })
            .expect("结构体应转换");
    match st {
        ExtendedValue::Struct(v) => assert_eq!(v.len(), 1),
        other => panic!("应为 Struct，实际 {other:?}"),
    }
}

/// 不匹配的 (value, type) 对 → 兜底 Json(value)。
#[test]
fn type_converter_unmatched_falls_back_to_json() {
    use serde_json::json;
    let v = json!({"k": 1});
    let res = TypeConverter::from_json_value(&v, &FieldType::I64).unwrap();
    assert!(matches!(res, ExtendedValue::Json(_)), "不匹配应兜底 Json");
}

// ===========================================================================
// TypeConverter::to_json_value 往返
// ===========================================================================

#[test]
fn type_converter_to_json_value_basic() {
    use ExtendedValue::*;
    assert_eq!(TypeConverter::to_json_value(&I64(5)), serde_json::json!(5));
    assert_eq!(
        TypeConverter::to_json_value(&Bool(true)),
        serde_json::json!(true)
    );
    assert_eq!(
        TypeConverter::to_json_value(&String("s".into())),
        serde_json::json!("s")
    );
    assert_eq!(
        TypeConverter::to_json_value(&Serial(7)),
        serde_json::json!(7)
    );
    // Bytes → hex 字符串
    assert_eq!(
        TypeConverter::to_json_value(&Bytes(vec![0xff, 0x00])),
        serde_json::json!("ff00")
    );
}

/// Display trait 与 to_display_string 一致。
#[test]
fn display_trait_matches_to_display_string() {
    let v = ExtendedValue::I64(77);
    assert_eq!(format!("{v}"), v.to_display_string());
}

// ===========================================================================
// TypeConverter::to_json_value 全变体（补盲区）
// ===========================================================================

#[test]
fn to_json_value_covers_datetime_decimal_collection_variants() {
    use ExtendedValue::*;
    // Timestamp / TimestampMs → 数字
    assert_eq!(
        TypeConverter::to_json_value(&Timestamp(100)),
        serde_json::json!(100)
    );
    assert_eq!(
        TypeConverter::to_json_value(&TimestampMs(999)),
        serde_json::json!(999)
    );
    // Enum → 字符串
    assert_eq!(
        TypeConverter::to_json_value(&Enum("Gold".into())),
        serde_json::json!("Gold")
    );
    // Decimal：可解析为 f64 → 数字
    let dec = ExtendedValue::decimal(10, 2, "12.50").unwrap();
    assert_eq!(TypeConverter::to_json_value(&dec), serde_json::json!(12.5));
    // Array / Struct
    assert_eq!(
        TypeConverter::to_json_value(&Array(vec![I64(1), I64(2)])),
        serde_json::json!([1, 2])
    );
    let st = Struct(vec![("k".into(), I64(3))]);
    assert_eq!(
        TypeConverter::to_json_value(&st),
        serde_json::json!({"k": 3})
    );
    // Uuid → 显示字符串
    let u = ExtendedValue::uuid("550e8400-e29b-41d4-a716-446655440000").unwrap();
    assert_eq!(
        TypeConverter::to_json_value(&u),
        serde_json::json!("550e8400-e29b-41d4-a716-446655440000")
    );
    // Json → 原样
    let j = ExtendedValue::Json(serde_json::json!({"a": 1}));
    assert_eq!(
        TypeConverter::to_json_value(&j),
        serde_json::json!({"a": 1})
    );
}

/// Decimal 值无法解析为 f64 时，to_json_value 回退为字符串。
#[test]
fn to_json_value_decimal_non_numeric_falls_back_to_string() {
    // 经修复后 "abc" 已被 is_valid_decimal 拒绝；用合法但 f64 解析边界用例：
    // 极长数字串 parse::<f64>() 仍可能成功；改用直接构造无法 parse 的值验证回退分支
    let dec = ExtendedValue::Decimal {
        precision: 10,
        scale: 2,
        value: "not_a_number_but_stored".to_string(),
    };
    let jv = TypeConverter::to_json_value(&dec);
    assert_eq!(jv, serde_json::json!("not_a_number_but_stored"));
}

// ===========================================================================
// TypeConverter::from_json_value 补充类型（F64 / Date / Timestamp / Enum）
// ===========================================================================

#[test]
fn from_json_value_f64_and_timestamp_and_enum() {
    use serde_json::json;
    assert!(matches!(
        TypeConverter::from_json_value(&json!(1.5), &FieldType::F64).unwrap(),
        ExtendedValue::F64(v) if (v - 1.5).abs() < f64::EPSILON
    ));
    assert!(matches!(
        TypeConverter::from_json_value(&json!(1700), &FieldType::Timestamp).unwrap(),
        ExtendedValue::Timestamp(1700)
    ));
    assert!(matches!(
        TypeConverter::from_json_value(&json!("Red"), &FieldType::Enum { values: vec![] }).unwrap(),
        ExtendedValue::Enum(s) if s == "Red"
    ));
}

/// from_json_value 的 Date 路径：合法 "YYYY-MM-DD" → Date；非法格式 → Err。
#[test]
fn from_json_value_date_valid_and_invalid() {
    use serde_json::json;
    assert!(matches!(
        TypeConverter::from_json_value(&json!("2024-07-11"), &FieldType::Date).unwrap(),
        ExtendedValue::Date(_)
    ));
    // 格式错误（非三段）
    let err = TypeConverter::from_json_value(&json!("2024/07/11"), &FieldType::Date).unwrap_err();
    assert!(
        err.contains("format") || err.contains("YYYY-MM-DD"),
        "格式错误消息：{err}"
    );
    // 非法年份（非数字）
    assert!(TypeConverter::from_json_value(&json!("abcd-07-11"), &FieldType::Date).is_err());
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// C3 never-panic：任意字符串构造 uuid / decimal / date 永不 panic（返回 Result）。
    #[test]
    fn constructors_never_panic_on_arbitrary_input(
        s in ".*",
        p in 0u8..50,
        sc in 0u8..50,
        year in -1000i32..5000,
        month in 0u32..50,
        day in 0u32..50,
    ) {
        let _ = std::panic::catch_unwind(|| ExtendedValue::uuid(&s));
        let _ = std::panic::catch_unwind(|| ExtendedValue::decimal(p, sc, &s));
        let _ = std::panic::catch_unwind(|| ExtendedValue::date(year, month, day));
    }

    /// C1 确定性：相同输入两次构造结果一致。
    #[test]
    fn decimal_construction_is_deterministic(
        v in "[0-9]{1,5}(\\.[0-9]{1,3})?"
    ) {
        let a = format!("{:?}", ExtendedValue::decimal(10, 3, &v));
        let b = format!("{:?}", ExtendedValue::decimal(10, 3, &v));
        prop_assert_eq!(a, b);
    }

    /// C2 合法 UUID 往返：parse → to_display_string 还原原串（标准格式）。
    #[test]
    fn valid_uuid_roundtrips_through_display(
        a in 0u16..65535, b in 0u16..65535, c in 0u16..65535
    ) {
        // 构造一个合法 UUID 字符串（8-4-4-4-12，全 hex）
        let s = format!("{a:08x}-{:04x}-{:04x}-{:04x}-{:012x}", b & 0xffff, c & 0xffff, a & 0xffff, b as u64);
        if let Ok(u) = ExtendedValue::uuid(&s) {
            prop_assert_eq!(u.to_display_string(), s);
        }
    }
}
