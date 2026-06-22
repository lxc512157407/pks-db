//! Bincode 格式解码
//!
//! 提供从 bincode 序列化格式解码 CompactValue 的能力。
//! 用于兼容旧的 bincode 编码数据。

use crate::storage::pks_backend::{CompactValue, SmallStr};

/// Bincode 反序列化中间类型
///
/// A-31 修复：改为 owned 类型（String 而非 `&str`），以便配合
/// `bincode::deserialize_from` + `Cursor` 精确获取消费的字节数。
#[derive(serde::Deserialize)]
enum BincodeValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(String),
    Array(Vec<BincodeValue>),
    Object(Vec<(String, BincodeValue)>),
}

/// 从 bincode 编码的字节解码 CompactValue
///
/// 与自定义二进制编码不同，bincode 使用 serde 序列化格式。
/// 返回解码后的值和**实际消耗的字节数**。
///
/// A-31 修复：原先对 Array/Object 返回 `bytes.len()` 作为消费字节数，
/// 这会在多值连续解码的场景下把后续值全部跳过。现在使用
/// `deserialize_from` + `Cursor` 精确测量消费字节数，并通过递归
/// 转换正确处理嵌套的 Array/Object。
pub fn decode_value_from_bytes_bincode(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    use std::io::Cursor;

    let mut cursor = Cursor::new(bytes);
    let value: BincodeValue = bincode::deserialize_from(&mut cursor).ok()?;
    let consumed = cursor.position() as usize;

    let cv = bincode_value_to_compact(&value);
    Some((cv, consumed))
}

/// 递归地将 BincodeValue 转换为 CompactValue
fn bincode_value_to_compact(v: &BincodeValue) -> CompactValue {
    match v {
        BincodeValue::Null => CompactValue::Null,
        BincodeValue::Bool(b) => CompactValue::Bool(*b),
        BincodeValue::I64(i) => CompactValue::I64(*i),
        BincodeValue::U64(u) => CompactValue::U64(*u),
        BincodeValue::F64(f) => CompactValue::F64(*f),
        BincodeValue::String(s) => SmallStr::new(s.as_str())
            .map(CompactValue::SmallStr)
            .unwrap_or_else(|| CompactValue::String(s.clone())),
        // 复合类型走 JSON 路径，递归处理嵌套结构
        BincodeValue::Array(_) | BincodeValue::Object(_) => {
            CompactValue::Json(bincode_value_to_json(v))
        }
    }
}

/// 递归地将 BincodeValue 转换为 serde_json::Value
fn bincode_value_to_json(v: &BincodeValue) -> serde_json::Value {
    use serde_json::Value;

    match v {
        BincodeValue::Null => Value::Null,
        BincodeValue::Bool(b) => Value::Bool(*b),
        BincodeValue::I64(i) => Value::Number((*i).into()),
        BincodeValue::U64(u) => Value::Number((*u).into()),
        BincodeValue::F64(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        BincodeValue::String(s) => Value::String(s.clone()),
        BincodeValue::Array(arr) => Value::Array(arr.iter().map(bincode_value_to_json).collect()),
        BincodeValue::Object(vec) => {
            let mut map = serde_json::Map::new();
            for (k, v) in vec {
                map.insert(k.clone(), bincode_value_to_json(v));
            }
            Value::Object(map)
        }
    }
}
