use super::*;

use crate::columnar_store::ColumnValue;

fn compact_of(vals: Vec<ColumnValue>, row: usize) -> CompactValue {
    let col = ColumnBlock::from_values(vals);

    typed_get_compact(&col.data, row)
}

/// 未 finalize 的 pending 回退臂（28-31）+ typed OOB → Null。

#[test]

fn r25_pending_fallback_and_oob() {
    let mut col = ColumnBlock::new();

    col.push(ColumnValue::I64(42));

    assert!(matches!(column_get_compact(&col, 0), CompactValue::I64(42)));

    let done = ColumnBlock::from_values(vec![ColumnValue::I64(1)]);

    assert!(matches!(
        typed_get_compact(&done.data, 9),
        CompactValue::Null
    ));
}

/// I4 nibble：负数符号扩展 + 奇偶 lane + OOB Null。

#[test]

fn r25_i4_nibble() {
    let vals = vec![ColumnValue::I4(-8), ColumnValue::I4(7), ColumnValue::I4(-1)];

    assert!(matches!(compact_of(vals.clone(), 0), CompactValue::I64(-8)));

    assert!(matches!(compact_of(vals.clone(), 1), CompactValue::I64(7)));

    assert!(matches!(compact_of(vals.clone(), 2), CompactValue::I64(-1)));

    assert!(matches!(compact_of(vals, 9), CompactValue::Null));
}

/// 时间/布尔/日期族臂（OOB 均落 Null）。

#[test]

fn r25_time_bool_int_arms() {
    assert!(matches!(
        compact_of(vec![ColumnValue::Time(7)], 0),
        CompactValue::I64(7)
    ));

    assert!(matches!(
        compact_of(vec![ColumnValue::Timestamp(9)], 0),
        CompactValue::I64(9)
    ));

    assert!(matches!(
        compact_of(vec![ColumnValue::Bool(true)], 0),
        CompactValue::Bool(true)
    ));

    assert!(matches!(
        compact_of(vec![ColumnValue::Bool(true)], 5),
        CompactValue::Null
    ));

    assert!(matches!(
        compact_of(vec![ColumnValue::Date(100)], 0),
        CompactValue::I64(100)
    ));
}

/// 变长族：Str / Bytes hex / Json 双形态（合法解析 + 解析失败回退串）。

#[test]

fn r25_varlen_arms() {
    let s = compact_of(vec![ColumnValue::Str("x".into())], 0);

    assert!(matches!(
        s,
        CompactValue::SmallStr(_) | CompactValue::String(_)
    ));

    let b = compact_of(vec![ColumnValue::Bytes(vec![1, 2])], 0);

    assert!(matches!(
        b,
        CompactValue::SmallStr(_) | CompactValue::String(_)
    ));

    let j = compact_of(vec![ColumnValue::Json(br#"{"k":1}"#.to_vec())], 0);

    assert!(matches!(j, CompactValue::Json(_)));

    let bad = compact_of(vec![ColumnValue::Json(b"{nope".to_vec())], 0);

    assert!(matches!(
        bad,
        CompactValue::SmallStr(_) | CompactValue::String(_)
    ));

    assert!(matches!(
        compact_of(vec![ColumnValue::Str("x".into())], 4),
        CompactValue::Null
    ));
}

/// 标识/网络/几何族 → 字符串化 + Decimal128 原生数值变体。

#[test]

fn r25_identity_and_geo_arms() {
    for vals in [
        vec![ColumnValue::Uuid(0x0102)],
        vec![ColumnValue::IPv4(0x7F00_0001)],
        vec![ColumnValue::IPv6(1)],
        vec![ColumnValue::MacAddr(0xAABBCCDDEEFF)],
        vec![ColumnValue::Point(1.0, 2.0)],
        vec![ColumnValue::Rect(0.0, 0.0, 3.0, 4.0)],
    ] {
        let c = compact_of(vals, 0);

        assert!(
            matches!(c, CompactValue::SmallStr(_) | CompactValue::String(_)),
            "标识/几何应字符串化"
        );
    }

    assert!(matches!(
        compact_of(vec![ColumnValue::Decimal128(250, 2)], 0),
        CompactValue::Decimal128(250, 2)
    ));
}
