//! Bincode 格式解码
//!
//! 提供从 bincode 序列化格式解码 CompactValue 的能力。
//! 用于兼容旧的 bincode 编码数据。

use crate::storage::pks_backend::{CompactValue, SmallStr};

/// Bincode 反序列化中间类型
#[derive(serde::Deserialize)]
enum BincodeValue<'a> {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(&'a str),
    Array(Vec<BincodeValue<'a>>),
    Object(Vec<(&'a str, BincodeValue<'a>)>),
}

/// 从 bincode 编码的字节解码 CompactValue
///
/// 与自定义二进制编码不同，bincode 使用 serde 序列化格式。
/// 返回解码后的值和消耗的字节数。
pub fn decode_value_from_bytes_bincode(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    let value: BincodeValue = match bincode::deserialize(bytes) {
        Ok(v) => v,
        Err(_) => return None,
    };

    match value {
        BincodeValue::Null => Some((CompactValue::Null, 4)),
        BincodeValue::Bool(b) => Some((CompactValue::Bool(b), 5)),
        BincodeValue::I64(i) => Some((CompactValue::I64(i), 12)),
        BincodeValue::U64(u) => Some((CompactValue::U64(u), 12)),
        BincodeValue::F64(f) => Some((CompactValue::F64(f), 12)),
        BincodeValue::String(s) => {
            let cv = SmallStr::new(s)
                .map(CompactValue::SmallStr)
                .unwrap_or(CompactValue::String(s.to_string()));
            Some((cv, 4 + 8 + s.len()))
        }
        BincodeValue::Array(arr) => convert_bincode_array(&arr, bytes.len()),
        BincodeValue::Object(vec) => convert_bincode_object(&vec, bytes.len()),
    }
}

/// 将 bincode 数组转换为 CompactValue
fn convert_bincode_array(
    arr: &[BincodeValue<'_>],
    total_len: usize,
) -> Option<(CompactValue, usize)> {
    use serde_json::Value;

    let values: Vec<Value> = arr
        .iter()
        .map(|v| match v {
            BincodeValue::Null => Value::Null,
            BincodeValue::Bool(b) => Value::Bool(*b),
            BincodeValue::I64(i) => Value::Number((*i).into()),
            BincodeValue::U64(u) => Value::Number((*u).into()),
            BincodeValue::F64(f) => serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            BincodeValue::String(s) => Value::String(s.to_string()),
            _ => Value::Null,
        })
        .collect();
    Some((CompactValue::Json(Value::Array(values)), total_len))
}

/// 将 bincode 对象转换为 CompactValue
fn convert_bincode_object(
    vec: &[(&str, BincodeValue<'_>)],
    total_len: usize,
) -> Option<(CompactValue, usize)> {
    use serde_json::Value;

    let mut map = serde_json::Map::new();
    for (k, v) in vec {
        let val: Value = match v {
            BincodeValue::Null => Value::Null,
            BincodeValue::Bool(b) => Value::Bool(*b),
            BincodeValue::I64(i) => Value::Number((*i).into()),
            BincodeValue::U64(u) => Value::Number((*u).into()),
            BincodeValue::F64(f) => serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            BincodeValue::String(s) => Value::String(s.to_string()),
            _ => Value::Null,
        };
        map.insert(k.to_string(), val);
    }
    Some((CompactValue::Json(Value::Object(map)), total_len))
}
