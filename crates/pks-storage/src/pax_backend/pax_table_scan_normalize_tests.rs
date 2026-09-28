//! pax_table_scan 归一化纯函数直测（R21 洼地定点）：
//! normalize_f64_string_row / normalize_decimal_row 的逐分支契约。

use crate::pax_backend::PaxTable;
use pks_common::value::{CompactValue, Row, SmallStr};

fn make_row(values: Vec<CompactValue>) -> Row {
    Row {
        key: 1,
        field_names: std::sync::Arc::new(vec![]),
        values: values.into(),
     system_values: std::collections::HashMap::new()}
}

/// normalize_f64_string_row：合法 f64 文本（含 ±inf）直转 F64，非法文本保留。
#[test]
fn normalize_f64_string_variants() {
    let mut row = make_row(vec![
        CompactValue::String("INF".into()),
        CompactValue::SmallStr(SmallStr::new("-inf").unwrap()),
        CompactValue::SmallStr(SmallStr::new("1.5").unwrap()),
        CompactValue::SmallStr(SmallStr::new("abc").unwrap()),
        CompactValue::F64(9.0),
    ]);
    PaxTable::normalize_f64_string_row(&[0, 1, 2, 3, 4], &mut row);
    assert_eq!(row.values[0], CompactValue::F64(f64::INFINITY), "INF 直转");
    assert_eq!(
        row.values[1],
        CompactValue::F64(f64::NEG_INFINITY),
        "-inf 直转"
    );
    assert_eq!(row.values[2], CompactValue::F64(1.5), "小数文本直转");
    assert_eq!(
        row.values[3],
        CompactValue::SmallStr(SmallStr::new("abc").unwrap()),
        "非法文本保留字符串"
    );
    assert_eq!(row.values[4], CompactValue::F64(9.0), "已是 F64 不动");
}

/// normalize_decimal_row：I64/U64/F64/字符串/Null/已是 Decimal 六分支。
#[test]
fn normalize_decimal_row_variants() {
    let mut row = make_row(vec![
        CompactValue::I64(250),
        CompactValue::U64(7),
        CompactValue::F64(1.5),
        CompactValue::String("12.34".into()),
        CompactValue::Null,
        CompactValue::Decimal128(99, 2),
        CompactValue::String("not-a-num".into()),
    ]);
    let dec_cols: Vec<(usize, u8)> = vec![(0, 2), (1, 0), (2, 1), (3, 2), (4, 2), (5, 2), (6, 2)];
    PaxTable::normalize_decimal_row(&dec_cols, &mut row);
    // 注意：CompactValue 手写 PartialEq 无 Decimal128 臂（恒 false），须解构比较
    let dec = |i: usize| match &row.values[i] {
        CompactValue::Decimal128(v, s) => Some((*v, *s)),
        _ => None,
    };
    assert_eq!(dec(0), Some((250, 2)), "I64 → i128@scale");
    assert_eq!(dec(1), Some((7, 0)), "U64 → i128@scale0");
    assert_eq!(dec(2), Some((15, 1)), "F64 1.5 → 15@1");
    assert_eq!(dec(3), Some((1234, 2)), "字符串 12.34 parse → 1234@2");
    assert_eq!(row.values[4], CompactValue::Null, "Null 穿透");
    assert_eq!(dec(5), Some((99, 2)), "已是 Decimal 不动");
    assert_eq!(
        row.values[6],
        CompactValue::String("not-a-num".into()),
        "非法文本宽松保留"
    );
}
