use super::*;

use crate::column_value::ColumnValue as CV;



#[test]

fn empty_defaults_to_i64() {

    let (col, nulls) = TypedColumn::from_values(&[]);

    assert!(matches!(col, TypedColumn::I64(_)), "空输入默认 I64");

    assert!(nulls.is_empty());

}



#[test]

fn all_null_marks_bitmap() {

    let (col, nulls) = TypedColumn::from_values(&[CV::Null, CV::Null]);

    assert!(nulls.iter().all(|&n| n), "全 null 位图全标");

    let _ = col;

}



#[test]

fn i64_narrow_values_dispatch() {

    let vals: Vec<CV> = (0..5i64).map(CV::I64).collect();

    let (col, nulls) = TypedColumn::from_values(&vals);

    assert!(matches!(col, TypedColumn::I64(_)), "i64 值落 I64 列");

    assert!(nulls.iter().all(|&n| !n));

}



#[test]

fn f64_values_dispatch_f64() {

    let vals = vec![CV::F64(1.5), CV::F64(2.5)];

    let (col, _) = TypedColumn::from_values(&vals);

    assert!(

        matches!(col, TypedColumn::F64(_)),

        "f64 值落 F64 列"

    );

}



#[test]

fn strings_dispatch_varlen() {

    let vals = vec![CV::Str("a".into()), CV::Str("bb".into())];

    let (col, _) = TypedColumn::from_values(&vals);

    // 字符串 → 非 I64/F64（Str 或 VarLen 形态——宽断言锁"非数值列"）

    assert!(!matches!(col, TypedColumn::I64(_)));

    assert!(!matches!(col, TypedColumn::F64(_)));

}



#[test]

fn mixed_int_and_null_keeps_int_with_nulls() {

    let vals = vec![CV::I64(1), CV::Null, CV::I64(3)];

    let (col, nulls) = TypedColumn::from_values(&vals);

    assert!(matches!(col, TypedColumn::I64(_)), "null 不抬升类型");

    assert!(!nulls[0] && nulls[1] && !nulls[2], "中位 null 标记");

}



#[test]

fn mixed_int_float_promotes() {

    let vals = vec![CV::I64(1), CV::F64(2.5)];

    let (col, _) = TypedColumn::from_values(&vals);

    assert!(

        matches!(col, TypedColumn::F64(_)),

        "int+float 混合抬升 F64"

    );

}

