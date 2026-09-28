//! 类型转换工具：CompactValue / ColumnValue / JSON / Row 互转

use crate::columnar_store::ColumnValue;
use pks_common::value::{CompactValue, Row, SmallStr};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// serde_json::Value → ColumnValue (interface layer only)
pub fn json_to_column_value(v: &Value) -> ColumnValue {
    match v {
        Value::Null => ColumnValue::Null,
        Value::Bool(b) => ColumnValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ColumnValue::I64(i)
            } else if let Some(f) = n.as_f64() {
                ColumnValue::F64(f)
            } else {
                ColumnValue::Null
            }
        }
        Value::String(s) => ColumnValue::Str(s.clone()),
        _ => ColumnValue::Str(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// ColumnValue → CompactValue
pub fn column_value_to_compact(cv: &ColumnValue) -> CompactValue {
    match cv {
        ColumnValue::Null => CompactValue::Null,
        ColumnValue::Bool(b) => CompactValue::Bool(*b),
        ColumnValue::I64(i) => CompactValue::I64(*i),
        ColumnValue::F64(f) => CompactValue::F64(*f),
        ColumnValue::Str(s) => {
            if let Some(ss) = SmallStr::new(s) {
                CompactValue::SmallStr(ss)
            } else {
                CompactValue::String(s.clone())
            }
        }
        // plan28：定点数保持数值变体（与 typed_get_compact 的 Decimal128 arm 一致），
        // Display/序列化边界再 canonical 化。此前落入 catch-all 的 Debug 字符串
        // （"Decimal128(3200, 2)"）会让行路径 parse_decimal_to_i128 失败 → 整列
        // NULL（GPU 组装路径 assemble_row + pending 回退两条消费者，TPC-H Q10 实锤）。
        ColumnValue::Decimal128(v, scale) => CompactValue::Decimal128(*v, *scale),
        _ => CompactValue::String(format!("{:?}", cv)),
    }
}

/// HashMap<String, Value> → Row
pub fn values_to_row(key: i64, values: &HashMap<String, Value>, field_names: &[String]) -> Row {
    let mut row_values = smallvec::smallvec![];
    for fname in field_names {
        let cv = match values.get(fname) {
            Some(v) => CompactValue::from_json_value(v.clone()),
            None => CompactValue::Null,
        };
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
     system_values: std::collections::HashMap::new()}
}

/// Vec<Value>（按 schema 字段顺序）→ Row，零 hash lookup，直接 index。
pub fn vec_values_to_row(key: i64, values: &[Value], field_names: &[String]) -> Row {
    let row_values: smallvec::SmallVec<[_; 8]> = values
        .iter()
        .map(|v| CompactValue::from_json_value(v.clone()))
        .collect();
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
     system_values: std::collections::HashMap::new()}
}

/// &[CompactValue] → Row（零转换，CompactValue 即用户物化格式）
pub fn compact_slice_to_row(key: i64, cvs: &[CompactValue], field_names: &Arc<Vec<String>>) -> Row {
    let mut row_values = smallvec::smallvec![];
    for (i, _fname) in field_names.iter().enumerate() {
        let cv = cvs.get(i).cloned().unwrap_or(CompactValue::Null);
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::clone(field_names),
        values: row_values,
     system_values: std::collections::HashMap::new()}
}

/// R16 补缺（type_convert.rs 51.6%→）：互转矩阵——JSON/ColumnValue/Compact/Row。
#[cfg(test)]
mod type_convert_r16_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_to_column_value_matrix() {
        assert!(matches!(
            json_to_column_value(&json!(null)),
            ColumnValue::Null
        ));
        assert!(matches!(
            json_to_column_value(&json!(true)),
            ColumnValue::Bool(true)
        ));
        assert!(matches!(
            json_to_column_value(&json!(5)),
            ColumnValue::I64(5)
        ));
        assert!(matches!(json_to_column_value(&json!(2.5)), ColumnValue::F64(f) if f == 2.5));
        assert!(matches!(json_to_column_value(&json!("s")), ColumnValue::Str(ref x) if x == "s"));
        // 大整数超 i64 → as_i64 失败落 as_f64
        assert!(matches!(
            json_to_column_value(&json!(1e300)),
            ColumnValue::F64(_)
        ));
        // 数组/对象 → 序列化字符串
        assert!(matches!(
            json_to_column_value(&json!([1, 2])),
            ColumnValue::Str(_)
        ));
        assert!(matches!(
            json_to_column_value(&json!({"k": 1})),
            ColumnValue::Str(_)
        ));
    }

    #[test]
    fn column_value_to_compact_str_split_and_decimal_identity() {
        // 短串 → SmallStr
        assert!(matches!(
            column_value_to_compact(&ColumnValue::Str("hi".into())),
            CompactValue::SmallStr(_)
        ));
        // 长串 → String
        let long = "x".repeat(40);
        assert!(matches!(
            column_value_to_compact(&ColumnValue::Str(long.clone())),
            CompactValue::String(ref s) if s == &long
        ));
        // Decimal128 恒等（plan28：Q10 实锤修复——不得落 Debug 字符串 catch-all）
        assert_eq!(
            column_value_to_compact(&ColumnValue::Decimal128(3200, 2)),
            CompactValue::Decimal128(3200, 2)
        );
        // 基础族
        assert_eq!(
            column_value_to_compact(&ColumnValue::Null),
            CompactValue::Null
        );
        assert_eq!(
            column_value_to_compact(&ColumnValue::Bool(true)),
            CompactValue::Bool(true)
        );
        assert_eq!(
            column_value_to_compact(&ColumnValue::I64(-7)),
            CompactValue::I64(-7)
        );
        assert_eq!(
            column_value_to_compact(&ColumnValue::F64(1.5)),
            CompactValue::F64(1.5)
        );
    }

    #[test]
    fn values_to_row_null_fills_missing_fields() {
        let mut m = std::collections::HashMap::new();
        m.insert("a".to_string(), json!(1));
        let row = values_to_row(9, &m, &["a".to_string(), "missing".to_string()]);
        assert_eq!(row.key, 9);
        assert_eq!(row.get("a"), Some(&CompactValue::I64(1)));
        assert_eq!(
            row.get("missing"),
            Some(&CompactValue::Null),
            "缺字段补 Null"
        );
    }

    #[test]
    fn vec_and_compact_slice_to_row() {
        let names = Arc::new(vec!["x".to_string(), "y".to_string()]);
        let r1 = vec_values_to_row(
            1,
            &[json!(true), json!("s")],
            &["x".to_string(), "y".to_string()],
        );
        assert_eq!(r1.get("x"), Some(&CompactValue::Bool(true)));
        assert_eq!(r1.get("y"), Some(&CompactValue::from("s")));

        let r2 = compact_slice_to_row(2, &[CompactValue::I64(5)], &names);
        assert_eq!(r2.get("x"), Some(&CompactValue::I64(5)));
        assert_eq!(
            r2.get("y"),
            Some(&CompactValue::Null),
            "cvs 短于字段表 → Null 齐宽"
        );
    }
}
