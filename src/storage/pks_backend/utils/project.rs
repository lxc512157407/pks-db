/// 字段投影和值转换
use crate::storage::pks_backend::types::{CompactValue, Row};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// 将 HashMap<String, Value> 转换为 CompactValue 数组
pub fn values_to_compact(
    values: &HashMap<String, Value>,
    field_names: &[String],
) -> Vec<CompactValue> {
    field_names
        .iter()
        .map(|name| {
            values
                .get(name)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null)
        })
        .collect()
}

/// 投影字段
pub fn project_fields(
    rows: Vec<Row>,
    fields: &HashMap<String, Vec<String>>,
    table: &str,
) -> Vec<Row> {
    let field_list = match fields.get(table) {
        Some(f) if !f.is_empty() => f,
        _ => return rows,
    };
    rows.into_iter()
        .map(|row| {
            let key = row.key;
            let mut new_field_names = Vec::new();
            let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
            for (fname, fval) in row.into_field_iter() {
                if field_list.iter().any(|f| f == &fname) {
                    new_field_names.push(fname);
                    new_values.push(fval);
                }
            }
            Row {
                key,
                field_names: Arc::new(new_field_names),
                values: new_values,
            }
        })
        .collect()
}
