/// Bitcask 后端工具模块 - 基础工具函数
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// 从全局 Entity 注册表获取表的字段名顺序
pub(crate) fn get_field_names(table: &str) -> Arc<Vec<String>> {
    Arc::new(
        crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default(),
    )
}

/// 从 HashMap 构造 Row
pub(crate) fn hashmap_to_row(
    key: i64,
    map: &HashMap<String, Value>,
    field_names: &Arc<Vec<String>>,
) -> Row {
    if field_names.is_empty() {
        let fn_vec: Vec<String> = map.keys().cloned().collect();
        let values = fn_vec
            .iter()
            .map(|k| {
                map.get(k)
                    .cloned()
                    .map(CompactValue::from_json_value)
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        return Row {
            key,
            field_names: Arc::new(fn_vec),
            values,
        };
    }
    let values = field_names
        .iter()
        .map(|f| {
            map.get(f.as_str())
                .cloned()
                .map(CompactValue::from_json_value)
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    Row {
        key,
        field_names: field_names.clone(),
        values,
    }
}

/// 从 JSON 字节中提取字段
pub(crate) fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    let search = format!("\"{}\":", field);
    let search_bytes = search.as_bytes();
    let mut pos = 0;
    while pos + search_bytes.len() <= json_bytes.len() {
        if &json_bytes[pos..pos + search_bytes.len()] == search_bytes {
            let val_start = pos + search_bytes.len();
            let mut vs = val_start;
            while vs < json_bytes.len() && json_bytes[vs] == b' ' {
                vs += 1;
            }
            if vs < json_bytes.len() {
                let mut depth = 0;
                let mut in_string = false;
                let mut escape = false;
                let mut end = vs;
                for &b in &json_bytes[vs..] {
                    if escape {
                        escape = false;
                        end += 1;
                        continue;
                    }
                    if b == b'\\' {
                        escape = true;
                        end += 1;
                        continue;
                    }
                    if b == b'"' {
                        in_string = !in_string;
                    }
                    if !in_string {
                        if b == b'{' || b == b'[' {
                            depth += 1;
                        } else if b == b'}' || b == b']' {
                            depth -= 1;
                            if depth < 0 {
                                break;
                            }
                        } else if b == b',' && depth == 0 {
                            break;
                        }
                    }
                    end += 1;
                }
                if end > vs {
                    let val_bytes = &json_bytes[vs..end];
                    if let Ok(val) = serde_json::from_slice::<Value>(val_bytes) {
                        return Some(val);
                    }
                }
            }
        }
        pos += 1;
    }
    None
}
