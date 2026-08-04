//! 类型转换工具：CompactValue / ColumnValue / JSON / Row 互转

use crate::storage::columnar_store::ColumnValue;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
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
    }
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
    }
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
    }
}
