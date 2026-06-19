//! 类型转换工具：CompactValue / ColumnValue / JSON / Row 互转

use crate::storage::columnar_store::ColumnValue;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// CompactValue → ColumnValue (zero JSON, binary path)
pub fn compact_to_column_value(cv: &CompactValue) -> ColumnValue {
    match cv {
        CompactValue::Null => ColumnValue::Null,
        CompactValue::Bool(b) => ColumnValue::Bool(*b),
        CompactValue::I64(i) => ColumnValue::Int64(*i),
        CompactValue::U64(u) => ColumnValue::Int64(*u as i64),
        CompactValue::F64(f) => ColumnValue::Float64(*f),
        CompactValue::SmallStr(s) => ColumnValue::String(s.as_str().to_string()),
        CompactValue::String(s) => ColumnValue::String(s.clone()),
        CompactValue::Json(v) => json_to_column_value(v),
    }
}

/// serde_json::Value → ColumnValue (interface layer only)
pub fn json_to_column_value(v: &Value) -> ColumnValue {
    match v {
        Value::Null => ColumnValue::Null,
        Value::Bool(b) => ColumnValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ColumnValue::Int64(i)
            } else if let Some(f) = n.as_f64() {
                ColumnValue::Float64(f)
            } else {
                ColumnValue::Null
            }
        }
        Value::String(s) => ColumnValue::String(s.clone()),
        _ => ColumnValue::String(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// ColumnValue → CompactValue
pub fn column_value_to_compact(cv: &ColumnValue) -> CompactValue {
    match cv {
        ColumnValue::Null => CompactValue::Null,
        ColumnValue::Bool(b) => CompactValue::Bool(*b),
        ColumnValue::Int64(i) => CompactValue::I64(*i),
        ColumnValue::Float64(f) => CompactValue::F64(*f),
        ColumnValue::String(s) => {
            if let Some(ss) = SmallStr::new(s) {
                CompactValue::SmallStr(ss)
            } else {
                CompactValue::String(s.clone())
            }
        }
    }
}

/// ColumnValue → serde_json::Value
#[allow(dead_code)]
pub fn column_value_to_json(cv: &ColumnValue) -> Value {
    match cv {
        ColumnValue::Null => Value::Null,
        ColumnValue::Bool(b) => Value::Bool(*b),
        ColumnValue::Int64(i) => serde_json::json!(i),
        ColumnValue::Float64(f) => serde_json::json!(f),
        ColumnValue::String(s) => Value::String(s.clone()),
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

/// Vec<ColumnValue> → Row (binary path)
pub fn compact_values_to_row(key: i64, cvs: &[ColumnValue], field_names: &[String]) -> Row {
    let mut row_values = smallvec::smallvec![];
    for (i, _fname) in field_names.iter().enumerate() {
        let cv = cvs
            .get(i)
            .map(column_value_to_compact)
            .unwrap_or(CompactValue::Null);
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
    }
}
