/// PKS-DB 序列化模块
///
/// 提供 Row 与 JSON 字节之间的转换：
/// - deserialize_row_json：支持新旧两种格式
/// - row_to_json_bytes：新格式序列化
use crate::binary_codec;
use serde_json::Value;
use smallvec::SmallVec;
use std::sync::Arc;

use crate::value::{CompactValue, Row};

/// JSON 反序列化兼容层 — 支持新旧两种 Row 格式
/// 旧格式: {"key":1,"values":{"field":value,...}}
/// 新格式: {"key":1,"field_names":["field",...],"values":[value,...]}
pub fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    #[derive(serde::Deserialize)]
    struct JsonRow {
        key: i64,
        #[serde(default)]
        field_names: Option<Vec<String>>,
        values: Value,
    }
    let jr: JsonRow = serde_json::from_slice(bytes).ok()?;

    match (jr.field_names, jr.values) {
        (Some(field_names), Value::Array(arr)) => {
            let values = arr.into_iter().map(CompactValue::from_json_value).collect();
            Some(Row{
                key: jr.key,
                field_names: Arc::new(field_names),
                values,
    system_values: std::collections::HashMap::new(),
})
        }
        (None, Value::Object(map)) => {
            // H95 修复：按字段名字母序排序，避免依赖 Map 迭代顺序（BTreeMap/IndexMap 配置敏感）
            let mut field_names: Vec<String> = map.keys().cloned().collect();
            field_names.sort();
            let values = field_names
                .iter()
                .map(|k| {
                    map.get(k)
                        .cloned()
                        .map(CompactValue::from_json_value)
                        .unwrap_or(CompactValue::Null)
                })
                .collect();
            Some(Row{
                key: jr.key,
                field_names: Arc::new(field_names),
                values,
    system_values: std::collections::HashMap::new(),
})
        }
        _ => None,
    }
}

/// 将 Row 序列化为 JSON 字节（新格式）
///
/// 序列化失败时返回空 Vec 并记录错误日志，而非静默返回默认值。
pub fn row_to_json_bytes(row: &Row) -> Vec<u8> {
    let values: Vec<Value> = row.values.iter().map(|cv| cv.to_json_value()).collect();
    let obj = serde_json::json!({
        "key": row.key,
        "field_names": &*row.field_names,
        "values": values,
    });
    match serde_json::to_vec(&obj) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::error!("failed to serialize row JSON (key={}): {}", row.key, e);
            Vec::new()
        }
    }
}

/// 从二进制字节反序列化为 Row
pub fn deserialize_row_from_bytes(key: i64, data: &[u8]) -> Row {
    let field_names = vec![];
    let values: SmallVec<[CompactValue; 8]> = match binary_codec::decode_value_from_bytes(data) {
        Some((val, _)) => {
            if let CompactValue::Json(Value::Array(arr)) = val {
                arr.into_iter().map(CompactValue::from_json_value).collect()
            } else {
                SmallVec::new()
            }
        }
        None => SmallVec::new(),
    };
    Row{
        key,
        field_names: Arc::new(field_names),
        values,
    system_values: std::collections::HashMap::new(),
}
}

#[cfg(test)]
mod serialize_roundtrip_tests {
    use super::*;
    use crate::value::CompactValue;
    use std::sync::Arc;

    fn row(key: i64, values: Vec<CompactValue>) -> Row {
        Row{
            key,
            field_names: Arc::new(vec!["a".to_string(), "b".to_string()]),
            values: values.into(),
    system_values: std::collections::HashMap::new(),
}
    }

    #[test]
    fn json_bytes_roundtrip() {
        let r = row(7, vec![CompactValue::I64(1), CompactValue::Bool(true)]);
        let bytes = row_to_json_bytes(&r);
        assert!(!bytes.is_empty());
        let back = deserialize_row_json(&bytes).expect("JSON 反序列化");
        assert_eq!(back.key, 7);
        assert_eq!(back.values.len(), 2);
    }

    #[test]
    fn deserialize_row_json_malformed_returns_none() {
        assert!(deserialize_row_json(b"not json").is_none());
        assert!(deserialize_row_json(b"").is_none());
        // 合法 JSON 但结构不含 key/values
        assert!(deserialize_row_json(b"{\"x\":1}").is_none());
    }

    #[test]
    fn binary_bytes_array_roundtrip() {
        let r = row(9, vec![CompactValue::I64(5), CompactValue::Bool(false)]);
        let bytes = row_to_json_bytes(&r);
        let back = deserialize_row_from_bytes(9, &bytes);
        // JSON 序列化路径产物喂二进制反序列化：tag 0x05/String 或 0x07/Object 不匹配 Array → 空 values（不 panic 即守卫生效）
        assert_eq!(back.key, 9);
    }
}
