/// 自研 Bitcask 引擎后端 - 实现 StorageBackend trait
///
/// 替代 pks_backend.rs，使用自研 PksEngine
use crate::entity::{self, EntityDef};
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::field_index::{Bitmap, FieldIndex};
use crate::storage::pks_backend::{
    CompactValue, Row, SmallStr, StorageBackend, Transaction, TransactionStatus,
};
use parking_lot::RwLock as PLRwLock;
use serde_json::Value;
use smallvec::{smallvec, SmallVec};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// 序列化格式标记（从 format 模块复用）
use super::bitcask::format::{FORMAT_BINCODE, FORMAT_V2};

// record_cache_key 已移除：改用 HashMap<String, HashMap<i64, Arc<Row>>> 双层结构，消除 String 分配

/// bincode 兼容的 Value 枚举（serde_json::Value 使用 deserialize_any，bincode 不支持）
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) enum BincodeValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    String(String),
    Array(Vec<BincodeValue>),
    Object(Vec<(String, BincodeValue)>),
}

/// bincode 序列化用的 Row 中间表示
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BincodeRow {
    pub(crate) key: i64,
    pub(crate) values: Vec<(String, BincodeValue)>,
}

fn value_to_bincode(v: &Value) -> BincodeValue {
    match v {
        Value::Null => BincodeValue::Null,
        Value::Bool(b) => BincodeValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                BincodeValue::I64(i)
            } else if let Some(u) = n.as_u64() {
                BincodeValue::U64(u)
            } else if let Some(f) = n.as_f64() {
                BincodeValue::F64(f)
            } else {
                BincodeValue::Null
            }
        }
        Value::String(s) => BincodeValue::String(s.clone()),
        Value::Array(arr) => BincodeValue::Array(arr.iter().map(value_to_bincode).collect()),
        Value::Object(map) => BincodeValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), value_to_bincode(v)))
                .collect(),
        ),
    }
}

fn bincode_to_value(v: BincodeValue) -> Value {
    match v {
        BincodeValue::Null => Value::Null,
        BincodeValue::Bool(b) => Value::Bool(b),
        BincodeValue::I64(i) => Value::Number(i.into()),
        BincodeValue::U64(u) => Value::Number(u.into()),
        BincodeValue::F64(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        BincodeValue::String(s) => Value::String(s),
        BincodeValue::Array(arr) => {
            let mut result = Vec::with_capacity(arr.len());
            for item in arr {
                result.push(bincode_to_value(item));
            }
            Value::Array(result)
        }
        BincodeValue::Object(vec) => {
            let mut map = serde_json::Map::with_capacity(vec.len());
            for (k, v) in vec {
                map.insert(k, bincode_to_value(v));
            }
            Value::Object(map)
        }
    }
}

/// BincodeValue → CompactValue（Row 创建专用，跳过 serde_json::Value 中间层）
fn bincode_to_compact_value(v: BincodeValue) -> CompactValue {
    match v {
        BincodeValue::Null => CompactValue::Null,
        BincodeValue::Bool(b) => CompactValue::Bool(b),
        BincodeValue::I64(i) => CompactValue::I64(i),
        BincodeValue::U64(u) => CompactValue::U64(u),
        BincodeValue::F64(f) => CompactValue::F64(f),
        BincodeValue::String(s) => SmallStr::new(&s)
            .map(CompactValue::SmallStr)
            .unwrap_or(CompactValue::String(s)),
        BincodeValue::Array(arr) => {
            let values: Vec<Value> = arr
                .into_iter()
                .map(|v| bincode_to_compact_value(v).to_json_value())
                .collect();
            CompactValue::Json(Value::Array(values))
        }
        BincodeValue::Object(vec) => {
            let map: serde_json::Map<String, Value> = vec
                .into_iter()
                .map(|(k, v)| (k, bincode_to_compact_value(v).to_json_value()))
                .collect();
            CompactValue::Json(Value::Object(map))
        }
    }
}

/// CompactValue → BincodeValue（Row 序列化专用）
fn compact_value_to_bincode(v: &CompactValue) -> BincodeValue {
    match v {
        CompactValue::Null => BincodeValue::Null,
        CompactValue::Bool(b) => BincodeValue::Bool(*b),
        CompactValue::I64(i) => BincodeValue::I64(*i),
        CompactValue::U64(u) => BincodeValue::U64(*u),
        CompactValue::F64(f) => BincodeValue::F64(*f),
        CompactValue::SmallStr(s) => BincodeValue::String(s.as_str().to_string()),
        CompactValue::String(s) => BincodeValue::String(s.clone()),
        CompactValue::Json(v) => value_to_bincode(v),
    }
}

/// 将 CompactValue 直接编码为紧凑字节流（V2 格式专用）
/// 使用 u8 variant tag（比 bincode 的 LEB128 更快解码）
#[inline]
fn encode_value_to_bytes(v: &CompactValue, buf: &mut Vec<u8>) {
    match v {
        CompactValue::Null => {
            buf.push(0);
        }
        CompactValue::Bool(b) => {
            buf.push(1);
            buf.push(if *b { 1 } else { 0 });
        }
        CompactValue::I64(i) => {
            buf.push(2);
            buf.extend_from_slice(&i.to_le_bytes());
        }
        CompactValue::U64(u) => {
            buf.push(3);
            buf.extend_from_slice(&u.to_le_bytes());
        }
        CompactValue::F64(f) => {
            buf.push(4);
            buf.extend_from_slice(&f.to_le_bytes());
        }
        CompactValue::SmallStr(s) => {
            buf.push(5);
            let bytes = s.as_str().as_bytes();
            buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        CompactValue::String(s) => {
            buf.push(5);
            let bytes = s.as_bytes();
            buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        CompactValue::Json(v) => {
            encode_json_value_to_bytes(v, buf);
        }
    }
}

/// 将 serde_json::Value 编码为紧凑字节流（嵌套 Json 值专用）
#[inline]
fn encode_json_value_to_bytes(v: &Value, buf: &mut Vec<u8>) {
    match v {
        Value::Null => buf.push(0),
        Value::Bool(b) => {
            buf.push(1);
            buf.push(if *b { 1 } else { 0 });
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                buf.push(2);
                buf.extend_from_slice(&i.to_le_bytes());
            } else if let Some(u) = n.as_u64() {
                buf.push(3);
                buf.extend_from_slice(&u.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                buf.push(4);
                buf.extend_from_slice(&f.to_le_bytes());
            }
        }
        Value::String(s) => {
            buf.push(5);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        Value::Array(arr) => {
            buf.push(6);
            buf.extend_from_slice(&(arr.len() as u32).to_le_bytes());
            for item in arr {
                encode_json_value_to_bytes(item, buf);
            }
        }
        Value::Object(map) => {
            buf.push(7);
            buf.extend_from_slice(&(map.len() as u32).to_le_bytes());
            for (k, val) in map {
                buf.extend_from_slice(&(k.len() as u32).to_le_bytes());
                buf.extend_from_slice(k.as_bytes());
                encode_json_value_to_bytes(val, buf);
            }
        }
    }
}

fn row_to_bincode(row: &Row) -> BincodeRow {
    BincodeRow {
        key: row.key,
        values: row
            .iter()
            .map(|(k, v)| (k.to_string(), compact_value_to_bincode(v)))
            .collect(),
    }
}

/// 直接从 key + values 引用序列化，零 clone
fn serialize_pair(key: i64, values: &HashMap<String, Value>) -> Vec<u8> {
    let bc = BincodeRow {
        key,
        values: values
            .iter()
            .map(|(k, v)| (k.clone(), value_to_bincode(v)))
            .collect(),
    };
    let encoded = bincode::serialize(&bc).expect("bincode serialize failed");
    let mut data = Vec::with_capacity(1 + encoded.len());
    data.push(FORMAT_BINCODE);
    data.extend_from_slice(&encoded);
    data
}

fn bincode_to_row(bc: BincodeRow) -> Row {
    let mut field_names = Vec::with_capacity(bc.values.len());
    let mut values = SmallVec::with_capacity(bc.values.len());
    for (k, v) in bc.values {
        field_names.push(k);
        values.push(bincode_to_compact_value(v));
    }
    Row {
        key: bc.key,
        field_names: Arc::new(field_names),
        values,
    }
}

/// 用共享 field_names 反序列化 bincode 行（scan 热路径：跳过 field_names 提取）
fn bincode_to_row_shared(bc: BincodeRow, shared_fn: &Arc<Vec<String>>) -> Row {
    let values: SmallVec<[CompactValue; 8]> = bc
        .values
        .into_iter()
        .map(|(_, v)| bincode_to_compact_value(v))
        .collect();
    Row::with_shared_fields(bc.key, shared_fn.clone(), values)
}

/// 序列化 Row（根据 schema 可用性选择 V2 或 V1 格式）
/// V2（无字段名 + bitmap）：schema 已注册，字段顺序由 shared_fn 保证
/// V1（bincode 带字段名）：无 schema，字段名存储在数据中
fn serialize_row(row: &Row, table: &str) -> Vec<u8> {
    let schema_fn = get_field_names(table);
    if schema_fn.is_empty() {
        // 无 schema → V1 格式（字段名存储在数据中，确保反序列化时可恢复）
        let bc = row_to_bincode(row);
        let encoded = bincode::serialize(&bc).expect("bincode serialize failed");
        let mut data = Vec::with_capacity(1 + encoded.len());
        data.push(FORMAT_BINCODE);
        data.extend_from_slice(&encoded);
        data
    } else {
        serialize_row_v2(row, &schema_fn)
    }
}

/// JSON 回退反序列化（cold path：旧格式兼容）
#[cold]
fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    let map: HashMap<String, Value> = serde_json::from_slice(bytes).ok()?;
    let field_names: Vec<String> = map.keys().cloned().collect();
    let values = field_names
        .iter()
        .map(|k| {
            map.get(k)
                .cloned()
                .map(CompactValue::from_json_value)
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    Some(Row {
        key: 0,
        field_names: Arc::new(field_names),
        values,
    })
}

/// 反序列化 Row（兼容旧格式 + 新 bincode 格式 + V2 格式）
/// 热路径优化：bincode 直接反序列化为 Vec<Value>，避免 HashMap 构建
fn deserialize_row(bytes: &[u8], table: &str) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // V2 格式：无字段名 + bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let shared_fn = get_field_names(table);
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], &shared_fn);
    }
    // V1 格式：bincode with format tag
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        return Some(bincode_to_row(bc));
    }
    // 旧格式：JSON（无标记头，向后兼容）
    deserialize_row_json(bytes)
}

/// 用共享 field_names 反序列化 bincode 行（scan 热路径专用）
/// 假设 bincode 字段顺序与 shared_fn 一致，直接跳过 field_names 提取
fn deserialize_row_shared(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // V2 格式：无字段名 + bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        return Some(bincode_to_row_shared(bc, shared_fn));
    }
    // JSON 回退：无法复用 shared_fn（字段顺序可能不同）
    deserialize_row_json(bytes)
}

/// 从 bincode 字节流中直接解码一个 BincodeValue 为 CompactValue
/// 返回 (CompactValue, bytes_consumed)，失败返回 None
/// 比 bincode::deserialize::<BincodeValue> + bincode_to_compact_value 更快：零中间分配
#[inline]
fn decode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    if bytes.is_empty() {
        return None;
    }
    let variant = bytes[0];
    match variant {
        0 => Some((CompactValue::Null, 1)),
        1 => {
            if bytes.len() < 2 {
                return None;
            }
            Some((CompactValue::Bool(bytes[1] != 0), 2))
        }
        2 => {
            if bytes.len() < 9 {
                return None;
            }
            let v = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            Some((CompactValue::I64(v), 9))
        }
        3 => {
            if bytes.len() < 9 {
                return None;
            }
            let v = u64::from_le_bytes(bytes[1..9].try_into().unwrap());
            Some((CompactValue::U64(v), 9))
        }
        4 => {
            if bytes.len() < 9 {
                return None;
            }
            let v = f64::from_le_bytes(bytes[1..9].try_into().unwrap());
            Some((CompactValue::F64(v), 9))
        }
        5 => {
            if bytes.len() < 5 {
                return None;
            }
            let len = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            if bytes.len() < 5 + len {
                return None;
            }
            let s = std::str::from_utf8(&bytes[5..5 + len]).ok()?;
            let cv = SmallStr::new(s)
                .map(CompactValue::SmallStr)
                .unwrap_or(CompactValue::String(s.to_string()));
            Some((cv, 5 + len))
        }
        6 => {
            if bytes.len() < 5 {
                return None;
            }
            let count = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            let mut pos = 5;
            let mut arr = Vec::with_capacity(count);
            for _ in 0..count {
                let (val, consumed) = decode_value_from_bytes(&bytes[pos..])?;
                arr.push(val.to_json_value());
                pos += consumed;
            }
            Some((CompactValue::Json(Value::Array(arr)), pos))
        }
        7 => {
            if bytes.len() < 5 {
                return None;
            }
            let count = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            let mut pos = 5;
            let mut map = serde_json::Map::with_capacity(count);
            for _ in 0..count {
                // key: String [u32 len][bytes]
                if bytes.len() < pos + 4 {
                    return None;
                }
                let key_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if bytes.len() < pos + key_len {
                    return None;
                }
                let key = std::str::from_utf8(&bytes[pos..pos + key_len])
                    .ok()?
                    .to_string();
                pos += key_len;
                // value
                let (val, consumed) = decode_value_from_bytes(&bytes[pos..])?;
                map.insert(key, val.to_json_value());
                pos += consumed;
            }
            Some((CompactValue::Json(Value::Object(map)), pos))
        }
        _ => None,
    }
}

/// 快速 scan 路径：从 bincode 值字节直接解码，跳过字段名
/// `key`: 已知的 record key
/// bincode v1 编码的 BincodeValue 解码（u32 variant tag + u64 字符串长度）
/// 格式：variant=u32(4B), 数据取决于 variant
fn decode_bincode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    if bytes.len() < 4 {
        return None;
    }
    let variant = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    match variant {
        0 => Some((CompactValue::Null, 4)),
        1 => {
            if bytes.len() < 5 {
                return None;
            }
            Some((CompactValue::Bool(bytes[4] != 0), 5))
        }
        2 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = i64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::I64(v), 12))
        }
        3 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::U64(v), 12))
        }
        4 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = f64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::F64(v), 12))
        }
        5 => {
            if bytes.len() < 12 {
                return None;
            }
            let len = u64::from_le_bytes(bytes[4..12].try_into().unwrap()) as usize;
            if bytes.len() < 12 + len {
                return None;
            }
            let s = std::str::from_utf8(&bytes[12..12 + len]).ok()?;
            let cv = SmallStr::new(s)
                .map(CompactValue::SmallStr)
                .unwrap_or(CompactValue::String(s.to_string()));
            Some((cv, 12 + len))
        }
        6 => {
            /* Array: u32 tag + u64 count + items (跳过，用 bincode::deserialize 回退) */
            None
        }
        7 => {
            /* Object: u32 tag + u64 count + entries (跳过，用 bincode::deserialize 回退) */
            None
        }
        _ => None,
    }
}

fn fast_scan_values(key: i64, value_bincode: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if value_bincode.len() < 8 {
        return None;
    }
    // Vec length: u64 LE (8 bytes)
    let vec_len = u64::from_le_bytes(value_bincode[0..8].try_into().unwrap()) as usize;
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(vec_len);
    for _ in 0..vec_len {
        // Skip field name String: [u64 len][bytes]
        if value_bincode.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(value_bincode[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        // Decode bincode-encoded BincodeValue (u32 variant tags)
        if value_bincode.len() < pos {
            return None;
        }
        let (val, consumed) = decode_bincode_value_from_bytes(&value_bincode[pos..])?;
        pos += consumed;
        values.push(val);
    }
    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// 快速 scan 路径（完整格式）：从完整 bincode 字节解码
fn fast_scan_row(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() || bytes.len() < 18 {
        return None;
    }
    match bytes[0] {
        FORMAT_BINCODE => {
            let data = &bytes[1..];
            let key = i64::from_le_bytes(data[0..8].try_into().unwrap());
            fast_scan_values(key, &data[8..], shared_fn)
        }
        FORMAT_V2 => {
            let data = &bytes[1..];
            let key = i64::from_le_bytes(data[0..8].try_into().unwrap());
            fast_scan_values_v2(key, &data[8..], shared_fn)
        }
        _ => None,
    }
}

/// V2 格式序列化 Row：无字段名 + bitmap 标记非空值
/// layout: [FORMAT_V2:1][key:8][bitmap:8][values...]
/// bitmap 按 field_names 顺序，bit i=1 表示第 i 个字段非空
fn serialize_row_v2(row: &Row, field_names: &[String]) -> Vec<u8> {
    // 构建 Row 字段值查找表
    let num_fields = field_names.len();
    let mut bitmap: u64 = 0;
    let mut values_buf = Vec::with_capacity(64);

    // Row 的 field_names 与 schema field_names 顺序一致（都来自 get_field_names）
    // 直接按 Row 的 values 顺序编码
    for (i, val) in row.values.iter().enumerate() {
        if i >= num_fields {
            break;
        }
        if !val.is_null() {
            bitmap |= 1u64 << i;
            encode_value_to_bytes(val, &mut values_buf);
        }
    }

    let total_len = 1 + 8 + 8 + values_buf.len();
    let mut data = Vec::with_capacity(total_len);
    data.push(FORMAT_V2);
    data.extend_from_slice(&row.key.to_le_bytes());
    data.extend_from_slice(&bitmap.to_le_bytes());
    data.extend_from_slice(&values_buf);
    data
}

/// V2 格式快速 scan 解码：从 bitmap + values 直接解码为 Row
/// `data` 布局: [bitmap:8B][values...]（不含 FORMAT_V2 和 key）
#[inline]
fn fast_scan_values_v2(key: i64, data: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            // 非空：解码值
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            pos += consumed;
            values.push(val);
        } else {
            // 空值：跳过
            values.push(CompactValue::Null);
        }
    }

    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// 原地构造版本：直接写入 Vec 缓冲区的 Row 槽位，零 memcpy
/// 用 ptr::write 逐字段初始化，避免在未初始化内存上调用 Drop
/// 初始化完成后，push values 直接写入 Vec 缓冲区中的 SmallVec
unsafe fn fast_scan_values_into(
    key: i64,
    value_bincode: &[u8],
    shared_fn: &Arc<Vec<String>>,
    slot: *mut Row,
) -> bool {
    if value_bincode.len() < 8 {
        return false;
    }
    let vec_len = u64::from_le_bytes(value_bincode[0..8].try_into().unwrap()) as usize;
    let mut pos = 8;
    // 逐字段 ptr::write 初始化，不调用旧值的 Drop（旧值是未初始化内存）
    unsafe {
        std::ptr::write(std::ptr::addr_of_mut!((*slot).key), key);
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).field_names),
            shared_fn.clone(),
        );
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).values),
            SmallVec::with_capacity(vec_len),
        );
    }
    // slot 已完全初始化，可以安全获取引用
    let row = unsafe { &mut *slot };
    for _ in 0..vec_len {
        if value_bincode.len() < pos + 8 {
            return false;
        }
        let str_len = u64::from_le_bytes(value_bincode[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        if value_bincode.len() < pos {
            return false;
        }
        let (val, consumed) = match decode_bincode_value_from_bytes(&value_bincode[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += consumed;
        row.values.push(val);
    }
    true
}

/// 原地构造版本：V2 格式直接写入 Vec 缓冲区 Row 槽位
unsafe fn fast_scan_values_v2_into(
    key: i64,
    data: &[u8],
    shared_fn: &Arc<Vec<String>>,
    slot: *mut Row,
) -> bool {
    if data.len() < 8 {
        return false;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = shared_fn.len();
    let mut pos = 8;
    unsafe {
        std::ptr::write(std::ptr::addr_of_mut!((*slot).key), key);
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).field_names),
            shared_fn.clone(),
        );
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).values),
            SmallVec::with_capacity(num_fields),
        );
    }
    let row = unsafe { &mut *slot };
    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            let (val, consumed) = match decode_value_from_bytes(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            pos += consumed;
            row.values.push(val);
        } else {
            row.values.push(CompactValue::Null);
        }
    }
    true
}

/// V2 投影解码：利用 bitmap 只解码指定字段，跳过其余字段
/// `data` 布局: [bitmap:8B][values...]（不含 FORMAT_V2 和 key）
/// `full_fn`: 完整 schema（用于确定字段总数和 bitmap 位数）
/// `field_indices`: 投影字段在 schema 中的位置
/// `projected_fn`: 投影字段名列表
fn fast_scan_values_v2_projected(
    key: i64,
    data: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = full_fn.len();
    // 预计算每个 schema 字段的偏移（只计算非空字段）
    // 同时记录目标字段的偏移
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(field_indices.len());
    let mut target_set: u64 = 0;
    for &idx in field_indices {
        if idx < 64 {
            target_set |= 1u64 << idx;
        }
    }
    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            if (target_set >> i) & 1 == 1 {
                // 目标字段：解码
                let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
                values.push(val);
                pos += consumed;
            } else {
                // 非目标字段：跳过
                let consumed = skip_v2_value(&data[pos..])?;
                pos += consumed;
            }
        }
        // 空值字段：bitmap bit=0，无需操作
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// V1 投影解码：遍历所有字段名，只解码目标字段的值
/// `data` 布局: [vec_len:8B][str_len:8B][str_bytes][value]...（不含 FORMAT_BINCODE 和 key）
fn fast_scan_values_v1_projected(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let vec_len = u64::from_le_bytes(data[0..8].try_into().unwrap()) as usize;
    // 构建 field_indices 的快速查找集
    let max_idx = field_indices.iter().copied().max().unwrap_or(0);
    let mut is_target = vec![false; max_idx + 1];
    for &idx in field_indices {
        if idx <= max_idx {
            is_target[idx] = true;
        }
    }
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(field_indices.len());
    for i in 0..vec_len {
        if data.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        if i <= max_idx && is_target[i] {
            // 目标字段：解码
            let (val, consumed) = decode_bincode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        } else {
            // 非目标字段：跳过
            let consumed = skip_bincode_value(&data[pos..])?;
            pos += consumed;
        }
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// 原地构造版本：V2 投影解码直接写入 Vec 缓冲区 Row 槽位
unsafe fn fast_scan_values_v2_projected_into(
    key: i64,
    data: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
    slot: *mut Row,
) -> bool {
    if data.len() < 8 {
        return false;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = full_fn.len();
    let mut pos = 8;
    unsafe {
        std::ptr::write(std::ptr::addr_of_mut!((*slot).key), key);
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).field_names),
            projected_fn.clone(),
        );
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).values),
            SmallVec::with_capacity(field_indices.len()),
        );
    }
    let row = unsafe { &mut *slot };
    let mut target_set: u64 = 0;
    for &idx in field_indices {
        if idx < 64 {
            target_set |= 1u64 << idx;
        }
    }
    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            if (target_set >> i) & 1 == 1 {
                let (val, consumed) = match decode_value_from_bytes(&data[pos..]) {
                    Some(v) => v,
                    None => return false,
                };
                row.values.push(val);
                pos += consumed;
            } else {
                let consumed = match skip_v2_value(&data[pos..]) {
                    Some(c) => c,
                    None => return false,
                };
                pos += consumed;
            }
        }
    }
    true
}

/// 原地构造版本：V1 投影解码直接写入 Vec 缓冲区 Row 槽位
unsafe fn fast_scan_values_v1_projected_into(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
    slot: *mut Row,
) -> bool {
    if data.len() < 8 {
        return false;
    }
    let vec_len = u64::from_le_bytes(data[0..8].try_into().unwrap()) as usize;
    let max_idx = field_indices.iter().copied().max().unwrap_or(0);
    let mut is_target = vec![false; max_idx + 1];
    for &idx in field_indices {
        if idx <= max_idx {
            is_target[idx] = true;
        }
    }
    let mut pos = 8;
    unsafe {
        std::ptr::write(std::ptr::addr_of_mut!((*slot).key), key);
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).field_names),
            projected_fn.clone(),
        );
        std::ptr::write(
            std::ptr::addr_of_mut!((*slot).values),
            SmallVec::with_capacity(field_indices.len()),
        );
    }
    let row = unsafe { &mut *slot };
    for i in 0..vec_len {
        if data.len() < pos + 8 {
            return false;
        }
        let str_len = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        if i <= max_idx && is_target[i] {
            let (val, consumed) = match decode_bincode_value_from_bytes(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            row.values.push(val);
            pos += consumed;
        } else {
            let consumed = match skip_bincode_value(&data[pos..]) {
                Some(c) => c,
                None => return false,
            };
            pos += consumed;
        }
    }
    true
}

/// 格式感知的投影反序列化（fallback 路径：for_each_value_direct）
#[inline(never)]
fn deserialize_row_projected_opt(
    bytes: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        FORMAT_V2 if bytes.len() > 9 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            fast_scan_values_v2_projected(key, &bytes[9..], full_fn, field_indices, projected_fn)
        }
        FORMAT_BINCODE if bytes.len() > 9 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            fast_scan_values_v1_projected(key, &bytes[9..], field_indices, projected_fn)
        }
        _ => None,
    }
}

/// 从 JSON 字节中提取字段（原 extract_field_from_raw 的 JSON 路径）
fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    // 快速路径：搜索 "field": 模式
    let search = format!("\"{}\":", field);
    let search_bytes = search.as_bytes();
    let mut pos = 0;
    while pos + search_bytes.len() <= json_bytes.len() {
        if &json_bytes[pos..pos + search_bytes.len()] == search_bytes {
            let val_start = pos + search_bytes.len();
            // 跳过空格
            let mut vs = val_start;
            while vs < json_bytes.len() && json_bytes[vs] == b' ' {
                vs += 1;
            }
            if vs < json_bytes.len() {
                // 找到值的结束位置（逗号或右花括号）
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

/// 把 serde_json 查询条件转为 BincodeValue（只转查询条件，不转数据）
fn filter_value_to_bincode(v: &Value) -> BincodeValue {
    value_to_bincode(v)
}

/// 在 BincodeValue 空间里直接比较（零 Value 转换）
fn bincode_eval_filter(field_val: &BincodeValue, filter_val: &BincodeValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(_) => bincode_values_equal(field_val, filter_val),
        FilterOp::Ne(_) => !bincode_values_equal(field_val, filter_val),
        FilterOp::Gt(_) => bincode_value_cmp(field_val, filter_val) == std::cmp::Ordering::Greater,
        FilterOp::Gte(_) => bincode_value_cmp(field_val, filter_val) != std::cmp::Ordering::Less,
        FilterOp::Lt(_) => bincode_value_cmp(field_val, filter_val) == std::cmp::Ordering::Less,
        FilterOp::Lte(_) => bincode_value_cmp(field_val, filter_val) != std::cmp::Ordering::Greater,
        FilterOp::In(list) => list.iter().any(|item| {
            let bc_item = filter_value_to_bincode(item);
            bincode_values_equal(field_val, &bc_item)
        }),
        FilterOp::Like(_) => match (field_val, filter_val) {
            (BincodeValue::String(s), BincodeValue::String(pat)) => s.contains(pat.as_str()),
            _ => false,
        },
        _ => false,
    }
}

fn bincode_values_equal(a: &BincodeValue, b: &BincodeValue) -> bool {
    match (a, b) {
        (BincodeValue::Null, BincodeValue::Null) => true,
        (BincodeValue::Bool(a), BincodeValue::Bool(b)) => a == b,
        (BincodeValue::I64(a), BincodeValue::I64(b)) => a == b,
        (BincodeValue::U64(a), BincodeValue::U64(b)) => a == b,
        (BincodeValue::F64(a), BincodeValue::F64(b)) => a == b,
        (BincodeValue::String(a), BincodeValue::String(b)) => a == b,
        // 跨类型比较：i64 vs u64
        (BincodeValue::I64(a), BincodeValue::U64(b)) => *a >= 0 && (*a as u64) == *b,
        (BincodeValue::U64(a), BincodeValue::I64(b)) => *b >= 0 && *a == (*b as u64),
        _ => false,
    }
}

fn bincode_value_cmp(a: &BincodeValue, b: &BincodeValue) -> std::cmp::Ordering {
    match (a, b) {
        (BincodeValue::I64(a), BincodeValue::I64(b)) => a.cmp(b),
        (BincodeValue::U64(a), BincodeValue::U64(b)) => a.cmp(b),
        (BincodeValue::F64(a), BincodeValue::F64(b)) => {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        }
        (BincodeValue::String(a), BincodeValue::String(b)) => a.cmp(b),
        (BincodeValue::Bool(a), BincodeValue::Bool(b)) => a.cmp(b),
        // 跨类型
        (BincodeValue::I64(a), BincodeValue::U64(b)) => {
            if *a < 0 {
                std::cmp::Ordering::Less
            } else {
                (*a as u64).cmp(b)
            }
        }
        (BincodeValue::U64(a), BincodeValue::I64(b)) => {
            if *b < 0 {
                std::cmp::Ordering::Greater
            } else {
                a.cmp(&(*b as u64))
            }
        }
        _ => std::cmp::Ordering::Equal,
    }
}

/// 读取 bincode v1 的 u64（8 字节 little-endian），返回 (value, bytes_consumed)
fn read_bincode_u64(bytes: &[u8]) -> Option<(u64, usize)> {
    if bytes.len() < 8 {
        return None;
    }
    let val = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    Some((val, 8))
}

/// 读取 bincode v1 的 u32（4 字节 little-endian），用于 enum variant index
fn read_bincode_u32(bytes: &[u8]) -> Option<(u32, usize)> {
    if bytes.len() < 4 {
        return None;
    }
    let val = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    Some((val, 4))
}

/// 跳过一个 BincodeValue 在字节流中的字节数（不反序列化）
/// 返回跳过的字节数，失败返回 None
/// 跳过 V2 格式中的一个值（u8 variant tag 编码）
fn skip_v2_value(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let variant = bytes[0];
    match variant {
        0 => Some(1),         // Null
        1 => Some(2),         // Bool
        2 | 3 | 4 => Some(9), // I64/U64/F64: 1 + 8
        5 => {
            // String: [u8 tag][u32 len][bytes]
            if bytes.len() < 5 {
                return None;
            }
            let len = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            Some(5 + len)
        }
        6 => {
            // Array: [u8 tag][u32 count][items...]
            if bytes.len() < 5 {
                return None;
            }
            let count = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            let mut consumed = 5;
            for _ in 0..count {
                let item_size = skip_v2_value(&bytes[consumed..])?;
                consumed += item_size;
            }
            Some(consumed)
        }
        7 => {
            // Object: [u8 tag][u32 count][entries...]
            if bytes.len() < 5 {
                return None;
            }
            let count = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
            let mut consumed = 5;
            for _ in 0..count {
                if bytes.len() < consumed + 4 {
                    return None;
                }
                let key_len =
                    u32::from_le_bytes(bytes[consumed..consumed + 4].try_into().unwrap()) as usize;
                consumed += 4 + key_len;
                let val_size = skip_v2_value(&bytes[consumed..])?;
                consumed += val_size;
            }
            Some(consumed)
        }
        _ => None,
    }
}

fn skip_bincode_value(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    // bincode v1: enum variant 为 u32 (4 bytes LE)
    let (variant, variant_size) = read_bincode_u32(bytes)?;
    let mut consumed = variant_size;
    match variant {
        0 => {}                     // Null: 无额外数据
        1 => consumed += 1,         // Bool: 1 byte
        2 | 3 | 4 => consumed += 8, // I64/U64/F64: 8 bytes
        5 => {
            // String: [len: u64 LE][bytes]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size + len as usize;
        }
        6 => {
            // Array: [len: u64 LE][items...]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size;
            for _ in 0..len {
                let item_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += item_size;
            }
        }
        7 => {
            // Object: [len: u64 LE][entries...]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size;
            for _ in 0..len {
                // key: String [len: u64 LE][bytes]
                let (key_len, key_len_size) = read_bincode_u64(&bytes[consumed..])?;
                consumed += key_len_size + key_len as usize;
                // value: BincodeValue
                let val_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += val_size;
            }
        }
        _ => return None,
    }
    Some(consumed)
}

/// JSON 字段匹配回退（cold path）
#[cold]
fn raw_field_matches_json(
    bytes: &[u8],
    field: &str,
    filter_bc: &BincodeValue,
    op: &FilterOp,
) -> bool {
    if let Some(field_val) = extract_field_from_json(bytes, field) {
        let filter_val = bincode_to_value(filter_bc.clone());
        let op_val = parse_filter(field, &filter_val);
        crate::storage::pks_backend::eval_filter_op(
            &CompactValue::from_json_value(field_val),
            &op_val,
        )
    } else {
        false
    }
}

/// 从原始 bincode 字节中直接扫描字段名，只反序列化目标字段的值（源码级优化）
/// 不反序列化 key，不反序列化其他字段的值，只做字节跳过
fn raw_field_matches_bincode(
    bytes: &[u8],
    field: &str,
    filter_bc: &BincodeValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    // V2 格式：无字段名 + bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..]; // skip FORMAT_V2 tag
                                // data: [key:8][bitmap:8][values...]
        if data.len() < 16 {
            return false;
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().unwrap());
        // 找到目标字段在 shared_fn 中的索引
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return false,
        };
        // 检查 bitmap 中对应位
        if (bitmap >> field_idx) & 1 == 0 {
            // 字段为 null
            let null_val = BincodeValue::Null;
            return bincode_eval_filter(&null_val, filter_bc, op);
        }
        // 跳过 field_idx 之前的值
        let mut pos = 16;
        for i in 0..field_idx {
            if (bitmap >> i) & 1 == 1 {
                match skip_v2_value(&data[pos..]) {
                    Some(size) => pos += size,
                    None => return false,
                }
            }
        }
        // 解码目标字段的值（V2 自定义编码）
        let (field_cv, _) = match decode_value_from_bytes(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        let field_bc = compact_value_to_bincode(&field_cv);
        return bincode_eval_filter(&field_bc, filter_bc, op);
    }
    // bincode 格式
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let data = &bytes[1..];
        // 跳过 key (i64 = 8 bytes LE)
        if data.len() < 8 {
            return false;
        }
        let mut pos = 8;

        // 读取 Vec<(String, BincodeValue)> 的长度 (u64 LE = 8 bytes)
        let (vec_len, len_size) = match read_bincode_u64(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += len_size;

        // 扫描每个条目，只反序列化目标字段
        for _ in 0..vec_len {
            // 读取字段名长度 (u64 LE = 8 bytes)
            let (name_len, len_size) = match read_bincode_u64(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            pos += len_size;
            if pos + name_len as usize > data.len() {
                return false;
            }
            let name_bytes = &data[pos..pos + name_len as usize];
            pos += name_len as usize;

            if name_bytes == field.as_bytes() {
                // 命中目标字段！只反序列化这一个 BincodeValue
                let field_val: BincodeValue = match bincode::deserialize(&data[pos..]) {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                return bincode_eval_filter(&field_val, filter_bc, op);
            } else {
                // 不是目标字段，跳过这个 BincodeValue 的字节
                match skip_bincode_value(&data[pos..]) {
                    Some(size) => pos += size,
                    None => return false,
                }
            }
        }
        return false;
    }
    // JSON 格式（向后兼容）
    raw_field_matches_json(bytes, field, filter_bc, op)
}

/// 自研 Bitcask 存储后端
pub struct BitcaskBackend {
    engine: PksEngine,
    transactions: RwLock<HashMap<String, Transaction>>,
    /// Per-table Field Index for indexed fields (in-memory)
    indexes: RwLock<HashMap<String, FieldIndex>>,
    /// L2: 热点缓存 — 双层结构消除 String 分配，parking_lot 消除 syscall
    record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
}

impl BitcaskBackend {
    /// 打开内存数据库
    pub fn open_memory() -> PksResult<Self> {
        let engine = PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
        })
    }

    /// 打开持久化数据库
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine = PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
        })
    }

    /// 确保命名空间存在，并为 i64 主键表启用直接数组索引
    fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            // 如果有 entity 定义带 indexed fields，用带索引的版本创建
            let indexed: Vec<String> = entity::get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                self.engine
                    .create_namespace(table)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            } else {
                self.engine
                    .create_namespace_with_index(table, &indexed)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            }

            // L 优化：为 i64 主键表启用直接数组索引
            if let Some(ent) = entity::get_entity(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536; // 初始容量，后续动态扩容
                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
            }
        }
        Ok(())
    }

    /// 保存到事务快照
    fn save_to_snapshot(&self, table: &str, key: i64, old_bytes: &[u8]) -> PksResult<()> {
        let snapshot_key = format!("{}\x00{}", table, key);
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// Update field index for a single record
    fn update_index(&self, table: &str, key: i64, values: &HashMap<String, Value>) {
        // Check which fields are indexed
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for field_name in &indexed_fields {
            if let Some(val) = values.get(field_name) {
                let val_str = match val {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => "null".to_string(),
                    _ => serde_json::to_string(val).unwrap_or_default(),
                };
                idx.add_record(field_name, &val_str, key as u32);
            }
        }
    }

    /// Batch update field index for multiple records (single lock acquisition)
    fn update_index_batch(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) {
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for (key, values) in rows {
            for field_name in &indexed_fields {
                if let Some(val) = values.get(field_name) {
                    let val_str = match val {
                        Value::Number(n) => n.to_string(),
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Null => "null".to_string(),
                        _ => serde_json::to_string(val).unwrap_or_default(),
                    };
                    idx.add_record(field_name, &val_str, *key as u32);
                }
            }
        }
    }

    /// Use field index to look up matching keys for equality filters.
    /// Returns None if no indexed field can be used.
    fn index_lookup(&self, table: &str, filters: &HashMap<String, Value>) -> Option<Vec<i64>> {
        let indexes = self.indexes.read().ok()?;
        let idx = indexes.get(table)?;

        // Try to find eq filters on indexed fields
        let mut result_bitmap: Option<Bitmap> = None;
        let mut used_index = false;

        for (field, val) in filters {
            // Only use for simple eq: val is a primitive (not an operator object)
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                continue;
            }

            // Check if this field is indexed
            if idx.indexed_fields().is_empty() || !idx.indexed_fields().contains(&field.as_str()) {
                continue;
            }

            let val_str = match val {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Null => "null".to_string(),
                _ => continue,
            };

            if let Some(bm) = idx.get_eq(field, &val_str) {
                used_index = true;
                result_bitmap = Some(match result_bitmap {
                    Some(existing) => existing.and(bm),
                    None => bm.clone(),
                });
            } else {
                // Value not in index → no matches
                used_index = true;
                result_bitmap = Some(Bitmap::new());
            }
        }

        if !used_index {
            return None;
        }

        let bm = result_bitmap?;
        Some(bm.iter_set().map(|pos| pos as i64).collect())
    }
}

/// 从全局 Entity 注册表获取表的字段名顺序（Arc 共享，scan 热路径复用）
fn get_field_names(table: &str) -> Arc<Vec<String>> {
    Arc::new(
        crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default(),
    )
}

/// 从 HashMap 构造 Row（使用 schema 字段顺序）
fn hashmap_to_row(key: i64, map: &HashMap<String, Value>, field_names: &Arc<Vec<String>>) -> Row {
    if field_names.is_empty() {
        // Fallback: 用 HashMap 的键顺序（不稳定，仅用于无 schema 的场景）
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

impl StorageBackend for BitcaskBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 BitcaskBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        self.ensure_namespace(&entity.table_name)?;
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        // 使用 schema 字段顺序序列化（确保 deserialize_row_shared 的共享 field_names 匹配）
        let field_names = get_field_names(table);
        let row = hashmap_to_row(key, &values, &field_names);
        let data = serialize_row(&row, table);
        let key_bytes = key.to_le_bytes();
        let offset = self
            .engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // L 优化：同步更新直接数组索引
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                di.set(key, offset);
            }
        }
        // Inline cache：插入时预填充缓存，后续读取零反序列化
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        // 小批量串行 / 大批量并行（线程开销 vs CPU 密集序列化的平衡点）
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = if rows.len() <= 1024 {
            rows.iter()
                .map(|(key, values)| {
                    let data = serialize_pair(*key, values);
                    (key.to_le_bytes().to_vec(), data)
                })
                .collect()
        } else {
            let num_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(rows.len());
            let chunk_size = (rows.len() + num_threads - 1) / num_threads;
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(num_threads);
                for chunk in rows.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (key, values) in chunk {
                            let data = serialize_pair(*key, values);
                            local.push((key.to_le_bytes().to_vec(), data));
                        }
                        local
                    }));
                }
                let mut result = Vec::with_capacity(rows.len());
                for h in handles {
                    result.extend(h.join().unwrap());
                }
                result
            })
        };

        // 批量写入存储（engine 内部已更新 field index，无需重复）
        let offsets = self
            .engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // L 优化：批量同步直接数组索引
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                for (i, &off) in offsets.iter().enumerate() {
                    di.set(rows[i].0, off);
                }
            }
        }
        // Inline cache：批量预填充缓存
        {
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            let field_names = get_field_names(table);
            for (key, values) in rows {
                let row = hashmap_to_row(*key, values, &field_names);
                table_cache.insert(*key, Arc::new(row));
            }
        }
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // L2 缓存命中：直接返回 Arc<Row>（仅原子引用计数 +1，零堆分配）
        if let Some(cached) = self
            .record_cache
            .read()
            .get(table)
            .and_then(|m| m.get(&key))
            .cloned()
        {
            return Ok(Some(cached));
        }
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => {
                let row = deserialize_row(&bytes, table)
                    .ok_or_else(|| PksError::StorageError("反序列化 Row 失败".into()))?;
                let arc_row = Arc::new(row);
                self.record_cache
                    .write()
                    .entry(table.to_string())
                    .or_default()
                    .insert(key, Arc::clone(&arc_row));
                Ok(Some(arc_row))
            }
            None => Ok(None),
        }
    }

    /// 零反序列化取原始字节（直接从引擎读取，不经过 Row 缓存）
    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => Ok(Some(Arc::new(bytes))),
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let data = serialize_row(&row, table);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // Inline cache：更新后刷新缓存
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            }
        };

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    crate::storage::pks_backend::apply_update_operation_to_value(
                        existing_val,
                        &op,
                    )?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        row.key = key;
        let data = serialize_row(&row, table);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // Inline cache：原子更新后刷新缓存
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();

        // 保存旧值到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // 失效 L2 缓存
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key);
        }
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let shared_fn = get_field_names(table);
        let has_direct = self
            .engine
            .get_ns_runtime_arc(table)
            .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
            .unwrap_or(false);
        // 零拷贝路径：scan_direct_foreach 直接从 mmap 切片解码，无中间 Vec<u8> 分配
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let ok = if fmt == FORMAT_V2 {
                    unsafe { fast_scan_values_v2_into(key, data, &shared_fn, ptr.add(count)) }
                } else {
                    unsafe { fast_scan_values_into(key, data, &shared_fn, ptr.add(count)) }
                };
                if ok {
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            // fallback: hash index + 回调路径
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Some(row) = fast_scan_row(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        // DirectIndex 已按 key 排序，hash index 需要排序
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    /// 投影扫描 — 只反序列化指定字段，跳过其余字段的解码
    /// 优化路径：DirectIndex mmap 直扫 + V2 bitmap 跳过 + 只解码目标字段
    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        if fields.is_empty() {
            return self.scan(table);
        }
        let shared_fn = get_field_names(table);
        // 计算投影字段在 schema 中的位置
        let field_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| shared_fn.iter().position(|s| s == f))
            .collect();
        if field_indices.is_empty() {
            return Ok(Vec::new());
        }
        let projected_fn: Arc<Vec<String>> = Arc::new(
            field_indices
                .iter()
                .map(|&i| shared_fn[i].clone())
                .collect(),
        );
        let has_direct = self
            .engine
            .get_ns_runtime_arc(table)
            .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
            .unwrap_or(false);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let ok = if fmt == FORMAT_V2 {
                    unsafe {
                        fast_scan_values_v2_projected_into(key, data, sf, fi, pf, ptr.add(count))
                    }
                } else {
                    unsafe { fast_scan_values_v1_projected_into(key, data, fi, pf, ptr.add(count)) }
                };
                if ok {
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Some(row) = deserialize_row_projected_opt(value_bytes, sf, fi, pf) {
                        rows.push(row);
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    /// 原始字节扫描 — 零反序列化开销，性能与 emdb 对标
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // 优先使用 DirectIndex 零回调扫描路径
        if let Ok(result) = self.engine.scan_raw_direct(table) {
            return Ok(result);
        }
        // fallback：hash index + 回调路径
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                if !value_bytes.is_empty()
                    && value_bytes[0] == FORMAT_BINCODE
                    && value_bytes.len() > 9
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    let raw = value_bytes[9..].to_vec();
                    result.push((key, raw));
                } else if !value_bytes.is_empty() {
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes) {
                        if let Some(key) = val.get("key").and_then(|k| k.as_i64()) {
                            result.push((key, value_bytes.to_vec()));
                        }
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }

    /// 排序索引二分范围查找（返回 record_ptr 列表）
    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan(table);
        }

        // Extract single-table filters (v0.5 multi-table format)
        let single_filters: HashMap<String, Value> = match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // Try using filters directly (single-table format)
                filters.clone()
            }
        };

        if single_filters.is_empty() {
            return self.scan(table);
        }

        let shared_fn = get_field_names(table);

        // 用 engine 的 field index 直接定位（比 backend 的 key 中转更快）
        // 找出第一个等值过滤条件用于索引查找
        let indexed_field = single_filters.iter().find(|(field, val)| {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                return false;
            }
            if let Some(entity) = entity::get_entity(table) {
                entity.fields.iter().any(|f| f.indexed && f.name == **field)
            } else {
                false
            }
        });

        if let Some((idx_field, idx_val)) = indexed_field {
            // 预计算非索引过滤条件（用于原始字节过滤）
            let remaining_filters: Vec<(String, BincodeValue, FilterOp)> = single_filters
                .iter()
                .filter(|(field, val)| {
                    // 跳过已走索引的字段
                    if let Some(entity) = entity::get_entity(table) {
                        !entity.fields.iter().any(|f| f.indexed && f.name == **field)
                    } else {
                        true
                    }
                })
                .map(|(field, val)| {
                    let bc_val = filter_value_to_bincode(val);
                    let op = parse_filter(field, val);
                    (field.clone(), bc_val, op)
                })
                .collect();

            // engine 直接通过 field index 定位 → 返回 (key, value) 对
            let entries = self
                .engine
                .query_by_field(table, idx_field, idx_val)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            // P0 优化：先在原始字节上过滤，再反序列化（省掉不匹配记录的反序列化开销）
            let mut rows: Vec<Row> = if remaining_filters.is_empty() {
                // 没有额外过滤条件，直接反序列化所有索引命中记录
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| deserialize_row_shared(&value_bytes, &shared_fn))
                    .collect()
            } else {
                // 有额外过滤条件：先在原始字节上检查，只反序列化通过的记录
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters.iter().all(|(field, bc_val, op)| {
                            raw_field_matches_bincode(&value_bytes, field, bc_val, op, &shared_fn)
                        });
                        if passes {
                            deserialize_row_shared(&value_bytes, &shared_fn)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        // No index available: 核心优化路径 — 在 bincode 空间匹配，不转换为 Value
        // 1. 把查询条件转为 BincodeValue（只做一次）
        let bincode_filters: Vec<(String, BincodeValue, FilterOp)> = single_filters
            .iter()
            .map(|(field, val)| {
                let bc_val = filter_value_to_bincode(val);
                let op = parse_filter(field, val);
                (field.clone(), bc_val, op)
            })
            .collect();

        // 2. Zone Map 裁剪：找出可能匹配的 Region，跳过不匹配的
        let zone_candidates = single_filters.iter().find_map(|(field, val)| {
            // 只对 zone_map 字段且数值条件有效
            let num = val.as_f64()?;
            if let Some(entity) = entity::get_entity(table) {
                if entity.fields.iter().any(|f| f.zone_map && f.name == *field) {
                    let c = self.engine.zone_map_candidates(field, num);
                    if c.len() < self.engine.region_count() {
                        return Some(c); // 有裁剪效果
                    }
                }
            }
            None
        });

        // 3. 在原始字节里匹配（零 Value 转换）
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        if let Some(ref candidates) = zone_candidates {
            self.engine
                .for_each_value_in_regions(table, candidates, |value_bytes| {
                    let passes = bincode_filters.iter().all(|(field, bc_val, op)| {
                        raw_field_matches_bincode(value_bytes, field, bc_val, op, &shared_fn)
                    });
                    if passes {
                        if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        } else {
            // 使用 DirectIndex mmap 遍历（跳过 hash index 的 collect+sort 开销）
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    let passes = bincode_filters.iter().all(|(field, bc_val, op)| {
                        raw_field_matches_bincode(value_bytes, field, bc_val, op, &shared_fn)
                    });
                    if passes {
                        if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = i64::from_le_bytes(key.try_into().unwrap());
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // P0 优化：iter_values_where 已经按 key 范围过滤，这里直接反序列化
        let shared_fn = get_field_names(table);
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn flush(&self) -> PksResult<()> {
        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "事务 {} 已存在",
                txn_id
            )));
        }

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: HashMap::new(),
        };

        txns.insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        txn.status = TransactionStatus::Committed;
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        // 恢复快照数据
        for (key, bytes) in &txn.snapshot {
            let parts: Vec<&str> = key.split('\x00').collect();
            if parts.len() >= 2 {
                if let Ok(key_val) = parts[1].parse::<i64>() {
                    let table = parts[0];
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)
                        .map_err(|e| PksError::StorageError(e.to_string()))?;
                    // 恢复缓存：从快照字节反序列化并更新缓存
                    if let Some(row) = deserialize_row(bytes, table) {
                        self.record_cache
                            .write()
                            .entry(table.to_string())
                            .or_default()
                            .insert(key_val, Arc::new(row));
                    }
                }
            }
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_get_after_insert() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();
        backend
            .insert("items", 42, HashMap::from([("value".into(), json!(42))]))
            .unwrap();
        let row = backend.get("items", 42).unwrap();
        assert!(row.is_some(), "get should return the inserted row");
        assert_eq!(row.unwrap().key, 42);
    }

    #[test]
    fn test_scan_range_uses_key_filter() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();

        for key in -5..5 {
            backend
                .insert("items", key, HashMap::from([("value".into(), json!(key))]))
                .unwrap();
        }

        let rows = backend.scan_range("items", -2, 3).unwrap();
        let keys: Vec<i64> = rows.into_iter().map(|row| row.key).collect();
        assert_eq!(keys, vec![-2, -1, 0, 1, 2]);
    }

    // =========================================================================
    // 辅助函数
    // =========================================================================

    /// 创建已注册 schema 的内存后端（用于 V2 格式路径）
    fn make_backend_with_schema(table: &str) -> BitcaskBackend {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: table.into(),
                ..Default::default()
            })
            .unwrap();
        backend
    }

    // =========================================================================
    // 1. BincodeValue 序列化/反序列化 — 各类型 roundtrip
    // =========================================================================

    #[test]
    fn test_bincode_value_null_roundtrip() {
        let v = BincodeValue::Null;
        let encoded = bincode::serialize(&v).unwrap();
        let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
        assert!(matches!(decoded, BincodeValue::Null));
    }

    #[test]
    fn test_bincode_value_bool_roundtrip() {
        for b in [true, false] {
            let v = BincodeValue::Bool(b);
            let encoded = bincode::serialize(&v).unwrap();
            let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
            assert!(matches!(decoded, BincodeValue::Bool(x) if x == b));
        }
    }

    #[test]
    fn test_bincode_value_i64_roundtrip() {
        for i in [0i64, -1, i64::MAX, i64::MIN, 42] {
            let v = BincodeValue::I64(i);
            let encoded = bincode::serialize(&v).unwrap();
            let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
            assert!(matches!(decoded, BincodeValue::I64(x) if x == i));
        }
    }

    #[test]
    fn test_bincode_value_u64_roundtrip() {
        for u in [0u64, 1, u64::MAX, 123456789] {
            let v = BincodeValue::U64(u);
            let encoded = bincode::serialize(&v).unwrap();
            let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
            assert!(matches!(decoded, BincodeValue::U64(x) if x == u));
        }
    }

    #[test]
    fn test_bincode_value_f64_roundtrip() {
        for f in [0.0f64, -1.5, f64::MAX, 3.14159] {
            let v = BincodeValue::F64(f);
            let encoded = bincode::serialize(&v).unwrap();
            let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
            assert!(matches!(decoded, BincodeValue::F64(x) if x.to_bits() == f.to_bits()));
        }
    }

    #[test]
    fn test_bincode_value_string_roundtrip() {
        for s in ["", "hello", "中文测试", &"a".repeat(1000)] {
            let v = BincodeValue::String(s.to_string());
            let encoded = bincode::serialize(&v).unwrap();
            let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
            assert!(matches!(decoded, BincodeValue::String(ref x) if x == s));
        }
    }

    #[test]
    fn test_bincode_value_array_roundtrip() {
        let v = BincodeValue::Array(vec![
            BincodeValue::I64(1),
            BincodeValue::Bool(true),
            BincodeValue::String("nested".into()),
        ]);
        let encoded = bincode::serialize(&v).unwrap();
        let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
        match decoded {
            BincodeValue::Array(arr) => {
                assert_eq!(arr.len(), 3);
                assert!(matches!(&arr[0], BincodeValue::I64(1)));
                assert!(matches!(&arr[1], BincodeValue::Bool(true)));
                assert!(matches!(&arr[2], BincodeValue::String(s) if s == "nested"));
            }
            _ => panic!("expected Array"),
        }
    }

    #[test]
    fn test_bincode_value_object_roundtrip() {
        let v = BincodeValue::Object(vec![
            ("key1".into(), BincodeValue::I64(42)),
            ("key2".into(), BincodeValue::Bool(false)),
        ]);
        let encoded = bincode::serialize(&v).unwrap();
        let decoded: BincodeValue = bincode::deserialize(&encoded).unwrap();
        match decoded {
            BincodeValue::Object(obj) => {
                assert_eq!(obj.len(), 2);
                assert_eq!(obj[0].0, "key1");
                assert!(matches!(&obj[0].1, BincodeValue::I64(42)));
            }
            _ => panic!("expected Object"),
        }
    }

    // =========================================================================
    // 2. BincodeRow 序列化/反序列化 roundtrip
    // =========================================================================

    #[test]
    fn test_bincode_row_roundtrip() {
        let row = BincodeRow {
            key: 12345,
            values: vec![
                ("name".into(), BincodeValue::String("Alice".into())),
                ("age".into(), BincodeValue::I64(30)),
                ("active".into(), BincodeValue::Bool(true)),
            ],
        };
        let encoded = bincode::serialize(&row).unwrap();
        let decoded: BincodeRow = bincode::deserialize(&encoded).unwrap();
        assert_eq!(decoded.key, 12345);
        assert_eq!(decoded.values.len(), 3);
        assert_eq!(decoded.values[0].0, "name");
        assert!(matches!(&decoded.values[0].1, BincodeValue::String(s) if s == "Alice"));
        assert!(matches!(&decoded.values[1].1, BincodeValue::I64(30)));
    }

    #[test]
    fn test_bincode_row_empty_values() {
        let row = BincodeRow {
            key: -1,
            values: vec![],
        };
        let encoded = bincode::serialize(&row).unwrap();
        let decoded: BincodeRow = bincode::deserialize(&encoded).unwrap();
        assert_eq!(decoded.key, -1);
        assert!(decoded.values.is_empty());
    }

    // =========================================================================
    // 3. value_to_bincode / bincode_to_value roundtrip（所有 JSON 类型）
    // =========================================================================

    #[test]
    fn test_value_to_bincode_roundtrip_all_types() {
        let cases: Vec<Value> = vec![
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            json!(42i64),
            json!(999u64),
            json!(3.14f64),
            json!("hello world"),
            json!([1, "two", null, true]),
            json!({"a": 1, "b": [2, 3]}),
        ];
        for original in cases {
            let bc = value_to_bincode(&original);
            let back = bincode_to_value(bc);
            assert_eq!(original, back, "roundtrip failed for {:?}", original);
        }
    }

    // =========================================================================
    // 4. bincode_to_compact_value / compact_value_to_bincode roundtrip
    // =========================================================================

    #[test]
    fn test_compact_bincode_roundtrip() {
        let cases: Vec<CompactValue> = vec![
            CompactValue::Null,
            CompactValue::Bool(true),
            CompactValue::Bool(false),
            CompactValue::I64(-42),
            CompactValue::U64(999),
            CompactValue::F64(2.718),
            CompactValue::String("hello world".into()),
        ];
        for cv in cases {
            let bc = compact_value_to_bincode(&cv);
            let back = bincode_to_compact_value(bc);
            assert_eq!(cv, back, "compact↔bincode roundtrip failed");
        }
    }

    // =========================================================================
    // 5. V2 格式编码/解码 — encode_value_to_bytes / decode_value_from_bytes
    // =========================================================================

    #[test]
    fn test_v2_encode_decode_null() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::Null, &mut buf);
        assert_eq!(buf, vec![0u8]);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 1);
        assert!(val.is_null());
    }

    #[test]
    fn test_v2_encode_decode_bool() {
        for b in [true, false] {
            let mut buf = Vec::new();
            encode_value_to_bytes(&CompactValue::Bool(b), &mut buf);
            assert_eq!(buf.len(), 2);
            let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
            assert_eq!(consumed, 2);
            assert_eq!(val.as_bool(), Some(b));
        }
    }

    #[test]
    fn test_v2_encode_decode_i64() {
        for i in [0i64, -1, i64::MAX, i64::MIN] {
            let mut buf = Vec::new();
            encode_value_to_bytes(&CompactValue::I64(i), &mut buf);
            assert_eq!(buf.len(), 9);
            let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
            assert_eq!(consumed, 9);
            assert_eq!(val.as_i64(), Some(i));
        }
    }

    #[test]
    fn test_v2_encode_decode_u64() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::U64(u64::MAX), &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 9);
        match val {
            CompactValue::U64(u) => assert_eq!(u, u64::MAX),
            _ => panic!("expected U64"),
        }
    }

    #[test]
    fn test_v2_encode_decode_f64() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::F64(std::f64::consts::PI), &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 9);
        match val {
            CompactValue::F64(f) => assert!((f - std::f64::consts::PI).abs() < 1e-15),
            _ => panic!("expected F64"),
        }
    }

    #[test]
    fn test_v2_encode_decode_string() {
        let s = "hello 世界";
        let cv = CompactValue::String(s.to_string());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.as_str(), Some(s));
    }

    #[test]
    fn test_v2_encode_decode_json_array() {
        let v = Value::Array(vec![json!(1), json!("two"), json!(null)]);
        let cv = CompactValue::Json(v.clone());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.to_json_value(), v);
    }

    #[test]
    fn test_v2_encode_decode_json_object() {
        let v = json!({"x": 10, "y": "hello"});
        let cv = CompactValue::Json(v.clone());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.to_json_value(), v);
    }

    // =========================================================================
    // 6. V2 serialize_row_v2 / fast_scan_values_v2 roundtrip
    // =========================================================================

    #[test]
    fn test_v2_row_roundtrip_all_fields() {
        let field_names = Arc::new(vec![
            "name".to_string(),
            "age".to_string(),
            "active".to_string(),
        ]);
        let row = Row::with_shared_fields(
            999,
            field_names.clone(),
            vec![
                CompactValue::String("Bob".into()),
                CompactValue::I64(25),
                CompactValue::Bool(true),
            ]
            .into(),
        );

        let encoded = serialize_row_v2(&row, &field_names);
        assert_eq!(encoded[0], FORMAT_V2);
        // key 从 offset 1 开始
        let key = i64::from_le_bytes(encoded[1..9].try_into().unwrap());
        assert_eq!(key, 999);

        let decoded = fast_scan_values_v2(999, &encoded[9..], &field_names).unwrap();
        assert_eq!(decoded.key, 999);
        assert_eq!(decoded.values.len(), 3);
        assert_eq!(decoded.values[0].as_str(), Some("Bob"));
        assert_eq!(decoded.values[1].as_i64(), Some(25));
        assert_eq!(decoded.values[2].as_bool(), Some(true));
    }

    #[test]
    fn test_v2_row_roundtrip_with_nulls() {
        let field_names = Arc::new(vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        let row = Row::with_shared_fields(
            1,
            field_names.clone(),
            vec![
                CompactValue::I64(10),
                CompactValue::Null,
                CompactValue::String("ok".into()),
            ]
            .into(),
        );

        let encoded = serialize_row_v2(&row, &field_names);
        // bitmap 应为 0b101 = 5
        let bitmap = u64::from_le_bytes(encoded[9..17].try_into().unwrap());
        assert_eq!(bitmap, 0b101);

        let decoded = fast_scan_values_v2(1, &encoded[9..], &field_names).unwrap();
        assert_eq!(decoded.values[0].as_i64(), Some(10));
        assert!(decoded.values[1].is_null());
        assert_eq!(decoded.values[2].as_str(), Some("ok"));
    }

    // =========================================================================
    // 7. skip_v2_value 跳过正确字节数
    // =========================================================================

    #[test]
    fn test_skip_v2_value_null() {
        assert_eq!(skip_v2_value(&[0]).unwrap(), 1);
    }

    #[test]
    fn test_skip_v2_value_bool() {
        assert_eq!(skip_v2_value(&[1, 1]).unwrap(), 2);
    }

    #[test]
    fn test_skip_v2_value_i64() {
        assert_eq!(skip_v2_value(&[2, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap(), 9);
    }

    #[test]
    fn test_skip_v2_value_string() {
        // tag=5, len=3, data=3 bytes
        let bytes = [5u8, 3, 0, 0, 0, b'a', b'b', b'c'];
        assert_eq!(skip_v2_value(&bytes).unwrap(), 8);
    }

    #[test]
    fn test_skip_v2_value_empty_bytes() {
        assert!(skip_v2_value(&[]).is_none());
    }

    #[test]
    fn test_skip_v2_value_invalid_variant() {
        assert!(skip_v2_value(&[99]).is_none());
    }

    // =========================================================================
    // 8. decode_value_from_bytes 边界情况
    // =========================================================================

    #[test]
    fn test_decode_value_from_bytes_empty() {
        assert!(decode_value_from_bytes(&[]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_bool() {
        // tag=1 但没有后续字节
        assert!(decode_value_from_bytes(&[1]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_i64() {
        // tag=2 但只有 4 字节（需要 8）
        assert!(decode_value_from_bytes(&[2, 1, 2, 3, 4]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_string() {
        // tag=5, len=100 但后续字节不足
        let bytes = [5u8, 100, 0, 0, 0, b'a'];
        assert!(decode_value_from_bytes(&bytes).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_invalid_variant() {
        assert!(decode_value_from_bytes(&[99]).is_none());
    }

    // =========================================================================
    // 9. raw_field_matches_bincode 优化路径
    // =========================================================================

    #[test]
    fn test_raw_field_matches_v2_eq() {
        let field_names = Arc::new(vec!["name".to_string(), "score".to_string()]);
        let row = Row::with_shared_fields(
            10,
            field_names.clone(),
            vec![CompactValue::String("Alice".into()), CompactValue::I64(95)].into(),
        );
        let encoded = serialize_row_v2(&row, &field_names);

        // 查询 score == 95
        let filter = BincodeValue::I64(95);
        let op = FilterOp::Eq(json!(95));
        assert!(raw_field_matches_bincode(
            &encoded,
            "score",
            &filter,
            &op,
            &field_names
        ));

        // 查询 score == 99（不匹配）
        let filter_miss = BincodeValue::I64(99);
        let op_miss = FilterOp::Eq(json!(99));
        assert!(!raw_field_matches_bincode(
            &encoded,
            "score",
            &filter_miss,
            &op_miss,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_v2_null_field() {
        let field_names = Arc::new(vec!["a".to_string(), "b".to_string()]);
        let row = Row::with_shared_fields(
            5,
            field_names.clone(),
            vec![CompactValue::I64(1), CompactValue::Null].into(),
        );
        let encoded = serialize_row_v2(&row, &field_names);

        // 查询 b == null
        let filter = BincodeValue::Null;
        let op = FilterOp::Eq(serde_json::Value::Null);
        assert!(raw_field_matches_bincode(
            &encoded,
            "b",
            &filter,
            &op,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_v2_field_not_in_schema() {
        let field_names = Arc::new(vec!["a".to_string()]);
        let row =
            Row::with_shared_fields(1, field_names.clone(), vec![CompactValue::I64(1)].into());
        let encoded = serialize_row_v2(&row, &field_names);

        let filter = BincodeValue::I64(1);
        let op = FilterOp::Eq(json!(1));
        // 查找不存在的字段
        assert!(!raw_field_matches_bincode(
            &encoded,
            "nonexistent",
            &filter,
            &op,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_empty_bytes() {
        let filter = BincodeValue::Null;
        let op = FilterOp::Eq(serde_json::Value::Null);
        assert!(!raw_field_matches_bincode(&[], "field", &filter, &op, &[]));
    }

    // =========================================================================
    // 10. record_cache L2 热点缓存
    // =========================================================================

    #[test]
    fn test_record_cache_hit_after_insert() {
        let backend = make_backend_with_schema("cache_test");
        backend
            .insert("cache_test", 1, HashMap::from([("val".into(), json!(42))]))
            .unwrap();

        // 第一次 get 应该命中缓存（insert 时已预填充）
        let row = backend.get("cache_test", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);

        // 第二次 get 也应命中
        let row2 = backend.get("cache_test", 1).unwrap().unwrap();
        assert_eq!(row2.key, 1);
    }

    #[test]
    fn test_record_cache_invalidated_on_delete() {
        let backend = make_backend_with_schema("cache_del");
        backend
            .insert(
                "cache_del",
                10,
                HashMap::from([("x".into(), json!("hello"))]),
            )
            .unwrap();

        // 验证缓存存在
        assert!(backend.get("cache_del", 10).unwrap().is_some());

        // 删除后缓存应失效
        backend.delete("cache_del", 10).unwrap();
        assert!(backend.get("cache_del", 10).unwrap().is_none());
    }

    #[test]
    fn test_record_cache_updated_on_update() {
        let backend = make_backend_with_schema("cache_upd");
        backend
            .insert("cache_upd", 1, HashMap::from([("v".into(), json!(10))]))
            .unwrap();

        // 更新
        backend
            .update("cache_upd", 1, HashMap::from([("v".into(), json!(20))]))
            .unwrap();

        // 缓存应更新
        let row = backend.get("cache_upd", 1).unwrap().unwrap();
        assert_eq!(
            *row.get("v").unwrap(),
            CompactValue::from_json_value(json!(20))
        );
    }

    // =========================================================================
    // 11. BitcaskBackend — 基本 CRUD 操作
    // =========================================================================

    #[test]
    fn test_insert_and_get() {
        let backend = make_backend_with_schema("crud");
        backend
            .insert(
                "crud",
                1,
                HashMap::from([("name".into(), json!("Alice")), ("age".into(), json!(30))]),
            )
            .unwrap();

        let row = backend.get("crud", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(
            *row.get("name").unwrap(),
            CompactValue::from_json_value(json!("Alice"))
        );
        assert_eq!(
            *row.get("age").unwrap(),
            CompactValue::from_json_value(json!(30))
        );
    }

    #[test]
    fn test_get_nonexistent_returns_none() {
        let backend = make_backend_with_schema("empty");
        assert!(backend.get("empty", 999).unwrap().is_none());
    }

    #[test]
    fn test_delete_removes_record() {
        let backend = make_backend_with_schema("del_test");
        backend
            .insert("del_test", 1, HashMap::from([("v".into(), json!(1))]))
            .unwrap();

        backend.delete("del_test", 1).unwrap();
        assert!(backend.get("del_test", 1).unwrap().is_none());
    }

    #[test]
    fn test_update_merges_fields() {
        let backend = make_backend_with_schema("upd_merge");
        backend
            .insert(
                "upd_merge",
                1,
                HashMap::from([("a".into(), json!(1)), ("b".into(), json!(2))]),
            )
            .unwrap();

        // 只更新 b
        backend
            .update("upd_merge", 1, HashMap::from([("b".into(), json!(99))]))
            .unwrap();

        let row = backend.get("upd_merge", 1).unwrap().unwrap();
        assert_eq!(*row.get("a").unwrap(), CompactValue::I64(1));
        assert_eq!(*row.get("b").unwrap(), CompactValue::I64(99));
    }

    #[test]
    fn test_update_nonexistent_inserts() {
        let backend = make_backend_with_schema("upd_new");
        backend
            .update("upd_new", 5, HashMap::from([("x".into(), json!("new"))]))
            .unwrap();

        let row = backend.get("upd_new", 5).unwrap().unwrap();
        assert_eq!(
            *row.get("x").unwrap(),
            CompactValue::from_json_value(json!("new"))
        );
    }

    // =========================================================================
    // 12. insert_many 批量写入
    // =========================================================================

    #[test]
    fn test_insert_many_and_scan() {
        let backend = make_backend_with_schema("batch");
        let rows: Vec<(i64, HashMap<String, Value>)> = (0..100)
            .map(|i| (i, HashMap::from([("val".into(), json!(i * 10))])))
            .collect();

        backend.insert_many("batch", &rows).unwrap();

        assert_eq!(backend.count("batch").unwrap(), 100);
        let scanned = backend.scan("batch").unwrap();
        assert_eq!(scanned.len(), 100);
    }

    #[test]
    fn test_insert_many_empty() {
        let backend = make_backend_with_schema("batch_empty");
        let rows: Vec<(i64, HashMap<String, Value>)> = vec![];
        backend.insert_many("batch_empty", &rows).unwrap();
        assert_eq!(backend.count("batch_empty").unwrap(), 0);
    }

    // =========================================================================
    // 13. scan 操作
    // =========================================================================

    #[test]
    fn test_scan_returns_all_rows_sorted() {
        let backend = make_backend_with_schema("scan_sort");
        for i in [5, 3, 1, 4, 2] {
            backend
                .insert("scan_sort", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }

        let rows = backend.scan("scan_sort").unwrap();
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn test_scan_empty_table() {
        let backend = make_backend_with_schema("scan_empty");
        let rows = backend.scan("scan_empty").unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn test_count() {
        let backend = make_backend_with_schema("cnt");
        for i in 0..50 {
            backend
                .insert("cnt", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        assert_eq!(backend.count("cnt").unwrap(), 50);
    }

    // =========================================================================
    // 14. get_raw 零反序列化读取
    // =========================================================================

    #[test]
    fn test_get_raw_returns_bytes() {
        let backend = make_backend_with_schema("raw");
        backend
            .insert("raw", 1, HashMap::from([("v".into(), json!("data"))]))
            .unwrap();

        let raw = backend.get_raw("raw", 1).unwrap();
        assert!(raw.is_some());
        let bytes = raw.unwrap();
        assert!(!bytes.is_empty());
    }

    #[test]
    fn test_get_raw_nonexistent() {
        let backend = make_backend_with_schema("raw_none");
        assert!(backend.get_raw("raw_none", 999).unwrap().is_none());
    }

    // =========================================================================
    // 15. flush 操作
    // =========================================================================

    #[test]
    fn test_flush_succeeds() {
        let backend = make_backend_with_schema("flush");
        backend
            .insert("flush", 1, HashMap::from([("v".into(), json!(1))]))
            .unwrap();
        assert!(backend.flush().is_ok());
    }

    // =========================================================================
    // 16. 事务 begin/commit/rollback
    // =========================================================================

    #[test]
    fn test_begin_returns_active_transaction() {
        let backend = make_backend_with_schema("txn_begin");
        let txn = backend.begin("tx1").unwrap();
        assert_eq!(txn.txn_id, "tx1");
        assert_eq!(txn.status, TransactionStatus::Active);
    }

    #[test]
    fn test_begin_duplicate_id_errors() {
        let backend = make_backend_with_schema("txn_dup");
        backend.begin("tx1").unwrap();
        assert!(backend.begin("tx1").is_err());
    }

    #[test]
    fn test_commit_nonexistent_errors() {
        let backend = make_backend_with_schema("txn_nocommit");
        assert!(backend.commit("ghost").is_err());
    }

    #[test]
    fn test_rollback_nonexistent_errors() {
        let backend = make_backend_with_schema("txn_noroll");
        assert!(backend.rollback("ghost").is_err());
    }

    #[test]
    fn test_commit_then_rollback_errors() {
        let backend = make_backend_with_schema("txn_after_commit");
        backend
            .insert(
                "txn_after_commit",
                1,
                HashMap::from([("v".into(), json!(1))]),
            )
            .unwrap();
        backend.begin("tx1").unwrap();
        backend.commit("tx1").unwrap();
        // commit 后不能再 rollback
        assert!(backend.rollback("tx1").is_err());
    }

    #[test]
    fn test_rollback_restores_deleted_record() {
        let backend = make_backend_with_schema("txn_restore");
        backend
            .insert("txn_restore", 1, HashMap::from([("v".into(), json!(100))]))
            .unwrap();

        backend.begin("tx1").unwrap();
        backend.delete("txn_restore", 1).unwrap();
        assert!(backend.get("txn_restore", 1).unwrap().is_none());

        backend.rollback("tx1").unwrap();
        let row = backend.get("txn_restore", 1).unwrap().unwrap();
        assert_eq!(
            *row.get("v").unwrap(),
            CompactValue::from_json_value(json!(100))
        );
    }

    // =========================================================================
    // 17. 持久化 open_path + 持久性验证
    // =========================================================================

    #[test]
    fn test_open_path_persists_data() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.pksdb");
        {
            let backend = BitcaskBackend::open_path(&db_path).unwrap();
            backend
                .create_table(&EntityDef {
                    table_name: "persist".into(),
                    ..Default::default()
                })
                .unwrap();
            backend
                .insert("persist", 1, HashMap::from([("v".into(), json!("hello"))]))
                .unwrap();
            backend.flush().unwrap();
        } // drop backend to release file locks on Windows

        // 打开同一文件
        let backend2 = BitcaskBackend::open_path(&db_path).unwrap();
        backend2
            .create_table(&EntityDef {
                table_name: "persist".into(),
                ..Default::default()
            })
            .unwrap();
        let row = backend2.get("persist", 1).unwrap();
        assert!(row.is_some(), "data should persist across open");
    }

    // =========================================================================
    // 18. scan_range 边界条件
    // =========================================================================

    #[test]
    fn test_scan_range_empty_result() {
        let backend = make_backend_with_schema("range_empty");
        for i in 0..5 {
            backend
                .insert("range_empty", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        // 范围外
        let rows = backend.scan_range("range_empty", 100, 200).unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn test_scan_range_all_negative_keys() {
        let backend = make_backend_with_schema("range_neg");
        for i in -10..-5 {
            backend
                .insert("range_neg", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        let rows = backend.scan_range("range_neg", -8, -6).unwrap();
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![-8, -7]);
    }

    // =========================================================================
    // 19. bincode_values_equal 跨类型比较
    // =========================================================================

    #[test]
    fn test_bincode_values_equal_cross_type_i64_u64() {
        let a = BincodeValue::I64(42);
        let b = BincodeValue::U64(42);
        assert!(bincode_values_equal(&a, &b));
        assert!(bincode_values_equal(&b, &a));
    }

    #[test]
    fn test_bincode_values_equal_negative_i64_vs_u64() {
        let a = BincodeValue::I64(-1);
        let b = BincodeValue::U64(u64::MAX);
        assert!(!bincode_values_equal(&a, &b));
    }

    // =========================================================================
    // 20. bincode_value_cmp 排序比较
    // =========================================================================

    #[test]
    fn test_bincode_value_cmp_i64_ordering() {
        assert_eq!(
            bincode_value_cmp(&BincodeValue::I64(1), &BincodeValue::I64(2)),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            bincode_value_cmp(&BincodeValue::I64(5), &BincodeValue::I64(5)),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            bincode_value_cmp(&BincodeValue::I64(10), &BincodeValue::I64(3)),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn test_bincode_value_cmp_string_ordering() {
        assert_eq!(
            bincode_value_cmp(
                &BincodeValue::String("apple".into()),
                &BincodeValue::String("banana".into())
            ),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn test_bincode_value_cmp_f64_ordering() {
        assert_eq!(
            bincode_value_cmp(&BincodeValue::F64(1.5), &BincodeValue::F64(2.5)),
            std::cmp::Ordering::Less
        );
    }

    // =========================================================================
    // 21. bincode_eval_filter 各种过滤操作
    // =========================================================================

    #[test]
    fn test_bincode_eval_filter_eq() {
        let field = BincodeValue::I64(42);
        let filter = BincodeValue::I64(42);
        let op = FilterOp::Eq(json!(42));
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    #[test]
    fn test_bincode_eval_filter_ne() {
        let field = BincodeValue::I64(42);
        let filter = BincodeValue::I64(99);
        let op = FilterOp::Ne(json!(99));
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    #[test]
    fn test_bincode_eval_filter_gt() {
        let field = BincodeValue::I64(10);
        let filter = BincodeValue::I64(5);
        let op = FilterOp::Gt(5.0);
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    #[test]
    fn test_bincode_eval_filter_lt() {
        let field = BincodeValue::I64(3);
        let filter = BincodeValue::I64(10);
        let op = FilterOp::Lt(10.0);
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    #[test]
    fn test_bincode_eval_filter_like() {
        let field = BincodeValue::String("hello world".into());
        let filter = BincodeValue::String("world".into());
        let op = FilterOp::Like("world".into());
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    #[test]
    fn test_bincode_eval_filter_in() {
        let field = BincodeValue::I64(2);
        let filter = BincodeValue::I64(2);
        let op = FilterOp::In(vec![json!(1), json!(2), json!(3)]);
        assert!(bincode_eval_filter(&field, &filter, &op));
    }

    // =========================================================================
    // 22. extract_field_from_json 提取 JSON 字段
    // =========================================================================

    #[test]
    fn test_extract_field_from_json_simple() {
        let json_bytes = r#"{"name":"Alice","age":30}"#.as_bytes();
        let val = extract_field_from_json(json_bytes, "name").unwrap();
        assert_eq!(val, json!("Alice"));
    }

    #[test]
    fn test_extract_field_from_json_nested() {
        let json_bytes = r#"{"a":1,"b":{"x":2},"c":3}"#.as_bytes();
        let val = extract_field_from_json(json_bytes, "b").unwrap();
        assert_eq!(val, json!({"x": 2}));
    }

    #[test]
    fn test_extract_field_from_json_not_found() {
        let json_bytes = r#"{"a":1}"#.as_bytes();
        assert!(extract_field_from_json(json_bytes, "missing").is_none());
    }

    // =========================================================================
    // 23. 多种值类型综合 insert/get roundtrip
    // =========================================================================

    #[test]
    fn test_insert_get_all_json_types() {
        let backend = make_backend_with_schema("all_types");
        let values = HashMap::from([
            ("null_val".into(), Value::Null),
            ("bool_val".into(), json!(true)),
            ("int_val".into(), json!(i64::MIN)),
            ("uint_val".into(), json!(u64::MAX)),
            ("float_val".into(), json!(std::f64::consts::E)),
            ("str_val".into(), json!("test string")),
            ("arr_val".into(), json!([1, 2, 3])),
            ("obj_val".into(), json!({"key": "value"})),
        ]);

        backend.insert("all_types", 1, values.clone()).unwrap();

        let row = backend.get("all_types", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert!(row.get("null_val").unwrap().is_null());
        assert_eq!(*row.get("bool_val").unwrap(), CompactValue::Bool(true));
        assert_eq!(*row.get("int_val").unwrap(), CompactValue::I64(i64::MIN));
        assert_eq!(
            *row.get("str_val").unwrap(),
            CompactValue::from_json_value(json!("test string"))
        );
    }

    // =========================================================================
    // 24. 多表隔离测试
    // =========================================================================

    #[test]
    fn test_multi_table_isolation() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "table_a".into(),
                ..Default::default()
            })
            .unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "table_b".into(),
                ..Default::default()
            })
            .unwrap();

        backend
            .insert("table_a", 1, HashMap::from([("v".into(), json!("a"))]))
            .unwrap();
        backend
            .insert("table_b", 1, HashMap::from([("v".into(), json!("b"))]))
            .unwrap();

        let row_a = backend.get("table_a", 1).unwrap().unwrap();
        let row_b = backend.get("table_b", 1).unwrap().unwrap();
        assert_eq!(
            *row_a.get("v").unwrap(),
            CompactValue::from_json_value(json!("a"))
        );
        assert_eq!(
            *row_b.get("v").unwrap(),
            CompactValue::from_json_value(json!("b"))
        );

        backend.delete("table_a", 1).unwrap();
        assert!(backend.get("table_a", 1).unwrap().is_none());
        // table_b 不受影响
        assert!(backend.get("table_b", 1).unwrap().is_some());
    }
}
