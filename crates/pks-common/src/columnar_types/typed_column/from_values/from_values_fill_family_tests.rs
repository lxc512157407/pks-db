use super::*;

use crate::column_value::ColumnValue as CV;



// ── 统一强转标量族（fill_scalar 各 dispatch 臂）─────────────



#[test]

fn i8_dispatch_with_null() {

    let vals = vec![CV::I8(1), CV::Null, CV::I8(3)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::I8(v) => assert_eq!(v.as_slice(), &[1, 0, 3]),

        other => panic!("期望 I8 列，实际 {other:?}"),

    }

    assert!(!nulls[0] && nulls[1] && !nulls[2]);

}



#[test]

fn i16_i32_u8_u16_u32_dispatch() {

    let (col, _) = TypedColumn::from_values(&[CV::I16(300)]);

    assert!(matches!(col, TypedColumn::I16(ref v) if v[0] == 300));

    let (col, _) = TypedColumn::from_values(&[CV::I32(70_000)]);

    assert!(matches!(col, TypedColumn::I32(ref v) if v[0] == 70_000));

    let (col, _) = TypedColumn::from_values(&[CV::U8(255)]);

    assert!(matches!(col, TypedColumn::U8(ref v) if v[0] == 255));

    let (col, _) = TypedColumn::from_values(&[CV::U16(65_000)]);

    assert!(matches!(col, TypedColumn::U16(ref v) if v[0] == 65_000));

    let (col, _) = TypedColumn::from_values(&[CV::U32(4_000_000_000)]);

    assert!(matches!(col, TypedColumn::U32(ref v) if v[0] == 4_000_000_000));

}



#[test]

fn f32_dispatch_with_null_zero_fill() {

    let vals = vec![CV::F32(1.5), CV::Null, CV::F32(-2.5)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::F32(v) => assert_eq!(v.as_slice(), &[1.5, 0.0, -2.5]),

        other => panic!("期望 F32 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn bool_dispatch_with_null() {

    let vals = vec![CV::Bool(true), CV::Null, CV::Bool(false)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Bool(v) => assert_eq!(v.as_slice(), &[true, false, false]),

        other => panic!("期望 Bool 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn u64_keeps_u64_coerces_i64_and_null() {

    let vals = vec![CV::U64(9), CV::I64(2), CV::Null];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::U64(v) => assert_eq!(v.as_slice(), &[9, 2, 0]),

        other => panic!("期望 U64 列，实际 {other:?}"),

    }

    assert!(nulls[2]);

}



// ── I4 nibble 打包（偶数位=高 nibble，奇数尾=零低 nibble）────



#[test]

fn i4_even_count_packs_pairs() {

    let vals = vec![CV::I4(1), CV::I4(2), CV::I4(3), CV::I4(-4)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::I4(buf) => {

            assert_eq!(buf.len(), 4);

            // -4 & 0xF = 0xC

            assert_eq!(buf.buf(), &[0x12, 0x3C]);

        }

        other => panic!("期望 I4 列，实际 {other:?}"),

    }

    assert!(nulls.iter().all(|&n| !n));

}



#[test]

fn i4_odd_tail_zeroes_low_nibble() {

    let vals = vec![CV::I4(7), CV::I4(-8), CV::I4(5)];

    let (col, _) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::I4(buf) => {

            assert_eq!(buf.len(), 3);

            // (7&0xF)<<4 | (-8&0xF=8) = 0x78；尾 (5<<4)&0xF0 = 0x50

            assert_eq!(buf.buf(), &[0x78, 0x50]);

        }

        other => panic!("期望 I4 列，实际 {other:?}"),

    }

}



#[test]

fn i4_null_packs_zero_placeholder() {

    let vals = vec![CV::I4(1), CV::Null, CV::I4(3)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::I4(buf) => assert_eq!(buf.buf(), &[0x10, 0x30]),

        other => panic!("期望 I4 列，实际 {other:?}"),

    }

    assert!(nulls[1], "Null 必须标位图");

}



// ── 时间族：原值保留 + 强转 + Null 置零 ─────────────────────



#[test]

fn date_pure_keeps_and_null_zeroes() {

    let vals = vec![CV::Date(100), CV::Null, CV::Date(300)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Date(v) => assert_eq!(v.as_slice(), &[100, 0, 300]),

        other => panic!("期望 Date 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn time_keeps_and_coerces_i64() {

    // Time(rank 7) > I64(rank 6)：混入 I64 走 fill_time 的强转臂

    let vals = vec![CV::Time(1), CV::I64(2)];

    let (col, _) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Time(v) => assert_eq!(v.as_slice(), &[1, 2]),

        other => panic!("期望 Time 列，实际 {other:?}"),

    }

}



#[test]

fn timestamp_keeps_and_null_zeroes() {

    let vals = vec![CV::Timestamp(5), CV::Null];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Timestamp(v) => assert_eq!(v.as_slice(), &[5, 0]),

        other => panic!("期望 Timestamp 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



// ── Decimal128：单一 scale 契约（BATCH-12：混 scale 退化 / 整数重标度）──



#[test]

fn decimal_uniform_scale_kept_verbatim() {

    // 单一 scale：原值保留（正常路径）

    let vals = vec![CV::Null, CV::Decimal128(250, 2), CV::Decimal128(300, 2)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Decimal128(v, scale) => {

            assert_eq!(v.as_slice(), &[0, 250, 300]);

            assert_eq!(scale, 2, "列 scale 取 Decimal128 携带值");

        }

        other => panic!("期望 Decimal128 列，实际 {other:?}"),

    }

    assert!(nulls[0]);

    assert!(!nulls[1] && !nulls[2]);

}



#[test]

fn decimal_mixed_scale_degrades_to_null() {

    // 混 scale（250@2 与 300@4）违反单一 scale 契约 → 整列退化 null，

    // 不静默把 0.0300 塞成 3.00（对齐 fill_vector 维度不齐先例）

    let vals = vec![CV::Null, CV::Decimal128(250, 2), CV::Decimal128(300, 4)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Decimal128(v, scale) => {

            assert_eq!(v.as_slice(), &[0, 0, 0], "混 scale 整列退化 null 占位");

            assert_eq!(scale, 2, "退化列 scale 保持首个携带值");

        }

        other => panic!("期望 Decimal128 列，实际 {other:?}"),

    }

    assert!(nulls.iter().all(|n| *n), "全部行标记 null");

}



#[test]

fn decimal_rescales_mixed_int() {

    // Decimal128(rank 15) > I64(rank 6)：混入 I64 按列 scale 重标度——

    // 整数 3 在 scale2 列是 300（3.00），不是裸 3（0.03）

    let vals = vec![CV::Decimal128(250, 2), CV::I64(3)];

    let (col, _) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Decimal128(v, scale) => {

            assert_eq!(v.as_slice(), &[250, 300]);

            assert_eq!(scale, 2);

        }

        other => panic!("期望 Decimal128 列，实际 {other:?}"),

    }

}



#[test]

fn decimal_rescale_overflow_degrades_row() {

    // i64::MAX × 10^38 溢 i128 → 溢出行退化 null，Decimal 行保留

    let vals = vec![CV::Decimal128(1, 38), CV::I64(i64::MAX)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Decimal128(v, _) => {

            assert_eq!(v.as_slice(), &[1, 0]);

        }

        other => panic!("期望 Decimal128 列，实际 {other:?}"),

    }

    assert!(!nulls[0]);

    assert!(nulls[1], "重标度溢出行退化 null");

}



#[test]

fn decimal_mixed_f64_degrades_row() {

    // F64 无整数语义：不再静默清零，该行退化 null

    let vals = vec![CV::Decimal128(250, 2), CV::F64(1.5)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Decimal128(v, _) => {

            assert_eq!(v.as_slice(), &[250, 0]);

        }

        other => panic!("期望 Decimal128 列，实际 {other:?}"),

    }

    assert!(!nulls[0]);

    assert!(nulls[1], "无整数语义混入行退化 null");

}



// ── 变长族：Bytes/Json/Str 路径 ─────────────────────────────



#[test]

fn bytes_keeps_bytes_and_wkb() {

    let vals = vec![CV::Bytes(b"ab".to_vec()), CV::Null, CV::Wkb(b"wu".to_vec())];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Bytes(vb) => {

            assert_eq!(vb.get(0), Some(&b"ab"[..]));

            assert_eq!(vb.get(1), Some(&[][..]), "Null 空占位保持 offsets 对齐");

            assert_eq!(vb.get(2), Some(&b"wu"[..]));

        }

        other => panic!("期望 Bytes 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn json_keeps_json_bytes_str_and_null() {

    // Json(rank 24) 最高：Bytes/Str 混入都归 fill_json

    let vals = vec![

        CV::Json(b"{}".to_vec()),

        CV::Bytes(b"x".to_vec()),

        CV::Str("hi".into()),

        CV::Null,

    ];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Json(vb) => {

            assert_eq!(vb.get(0), Some(&b"{}"[..]));

            assert_eq!(vb.get(1), Some(&b"x"[..]));

            assert_eq!(vb.get(2), Some(&b"hi"[..]));

            assert_eq!(vb.get(3), Some(&[][..]));

        }

        other => panic!("期望 Json 列，实际 {other:?}"),

    }

    assert!(nulls[3]);

}



#[test]

fn str_numeric_tostring_with_null() {

    let vals = vec![CV::I64(42), CV::Null, CV::Str("x".into())];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Str(vb) => {

            assert_eq!(vb.get_str(0), Some("42"));

            assert_eq!(vb.get_str(1), Some(""));

            assert_eq!(vb.get_str(2), Some("x"));

        }

        other => panic!("期望 Str 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn numeric_string_sniffed_to_i64() {

    // "42" parse 成功 → 整列检测 I64，不走 Str 路径（DSQP §7.1 同源语义）

    let vals = vec![CV::Str("42".into()), CV::Str("-7".into())];

    let (col, _) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::I64(v) => assert_eq!(v.as_slice(), &[42, -7]),

        other => panic!("数字字符串列应嗅探为 I64，实际 {other:?}"),

    }

}



#[test]

fn str_family_tostring_matrix() {

    // Str(rank 22) 高于全部数值/时间/标识符/几何 rank：

    // 每种类型与"非数字 Str"混列 → fill_str 的显式 to_string 臂逐个击破

    let cases: Vec<(CV, &str)> = vec![

        (CV::I4(1), "1"),

        (CV::I8(2), "2"),

        (CV::I16(3), "3"),

        (CV::I32(4), "4"),

        (CV::I64(5), "5"),

        (CV::U8(6), "6"),

        (CV::U16(7), "7"),

        (CV::U32(8), "8"),

        (CV::U64(9), "9"),

        (CV::F32(1.5), "1.5"),

        (CV::F64(2.5), "2.5"),

        (CV::Bool(true), "true"),

        (CV::Date(100), "100"),

        (CV::Time(200), "200"),

        (CV::Timestamp(300), "300"),

        (CV::Decimal128(250, 2), "250"),

        (CV::Uuid(7), "7"),

        (CV::IPv4(8), "8"),

        (CV::IPv6(9), "9"),

        (CV::MacAddr(10), "10"),

        (CV::Xml("<a/>".into()), "<a/>"),

        (CV::Point(1.5, 2.5), "1.5,2.5"),

        (CV::Rect(0.0, 0.0, 1.0, 1.0), "0,0,1,1"),

    ];

    for (val, expected) in cases {

        let vals = vec![val, CV::Str("s".into())];

        let (col, _) = TypedColumn::from_values(&vals);

        match &col {

            TypedColumn::Str(vb) => assert_eq!(

                vb.get_str(0),

                Some(expected),

                "类型 {} 的 Str 化结果",

                expected

            ),

            other => panic!("期望 Str 列（配对非数字 Str 压制 rank），实际 {other:?}"),

        }

    }

}



// ── 标识符/网络/几何：原值保留 + Null/异类置零 ───────────────



#[test]

fn uuid_keeps_and_zero_fills() {

    // Uuid(16) > I64(6)：混入 I64 走 fill_uuid 的置零臂

    let vals = vec![CV::Uuid(9), CV::Null, CV::I64(5)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Uuid(v) => assert_eq!(v.as_slice(), &[9, 0, 0]),

        other => panic!("期望 Uuid 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn net_types_keeps_and_null_zeroes() {

    let (col, nulls) = TypedColumn::from_values(&[CV::IPv4(1), CV::Null]);

    assert!(matches!(col, TypedColumn::IPv4(ref v) if v.as_slice() == &[1, 0]));

    assert!(nulls[1]);



    let (col, nulls) = TypedColumn::from_values(&[CV::IPv6(2), CV::Null]);

    assert!(matches!(col, TypedColumn::IPv6(ref v) if v.as_slice() == &[2, 0]));

    assert!(nulls[1]);



    let (col, nulls) = TypedColumn::from_values(&[CV::MacAddr(3), CV::Null]);

    assert!(matches!(col, TypedColumn::MacAddr(ref v) if v.as_slice() == &[3, 0]));

    assert!(nulls[1]);

}



#[test]

fn point_keeps_null_and_zero_fills() {

    let vals = vec![CV::Point(1.0, 2.0), CV::Null, CV::I64(9)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Point(v) => {

            assert_eq!(v.as_slice(), &[[1.0, 2.0], [0.0, 0.0], [0.0, 0.0]]);

        }

        other => panic!("期望 Point 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}



#[test]

fn rect_keeps_and_null_zeroes() {

    let vals = vec![CV::Rect(0.0, 0.0, 1.0, 1.0), CV::Null];

    let (col, nulls) = TypedColumn::from_values(&vals);

    match col {

        TypedColumn::Rect(v) => {

            assert_eq!(v.as_slice(), &[[0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]]);

        }

        other => panic!("期望 Rect 列，实际 {other:?}"),

    }

    assert!(nulls[1]);

}

