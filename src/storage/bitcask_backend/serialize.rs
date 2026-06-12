/// Bitcask 后端序列化模块 - V1/V2 格式编解码
use crate::protocol::FilterOp;
use crate::storage::binary_codec::{
    decode_value_from_bytes, decode_value_from_bytes_bincode,
    encode_value_to_bytes, eval_filter_binary, skip_value, FORMAT_V2,
};
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

// 序列化格式标记
use crate::storage::bitcask::format::FORMAT_BINCODE;

/// 序列化 Row（根据 schema 选择 V2 或 V1 格式）
pub(crate) fn serialize_row(row: &Row, table: &str) -> Vec<u8> {
    let schema_fn = super::utils::get_field_names(table);
    if schema_fn.is_empty() {
        let encoded = serialize_row_bincode(row);
        let mut data = Vec::with_capacity(1 + encoded.len());
        data.push(FORMAT_BINCODE);
        data.extend_from_slice(&encoded);
        data
    } else {
        serialize_row_v2(row, &schema_fn)
    }
}

/// JSON 回退反序列化
#[cold]
pub(crate) fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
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

/// 反序列化 Row
pub(crate) fn deserialize_row(bytes: &[u8], table: &str) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let shared_fn = super::utils::get_field_names(table);
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], &shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        if let Ok(bc) = bincode::deserialize::<BincodeRow>(&bytes[1..]) {
            return Some(bincode_row_to_row(bc));
        }
    }
    deserialize_row_json(bytes)
}

/// 共享字段名反序列化
#[allow(dead_code)]
pub(crate) fn deserialize_row_shared(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        if let Ok(bc) = bincode::deserialize::<BincodeRow>(&bytes[1..]) {
            return Some(bincode_row_to_row_shared(bc, shared_fn));
        }
    }
    deserialize_row_json(bytes)
}

/// 序列化 Row 为 bincode 格式
fn serialize_row_bincode(row: &Row) -> Vec<u8> {
    let bc = BincodeRow {
        key: row.key,
        values: row
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_json_value()))
            .collect(),
    };
    bincode::serialize(&bc).expect("bincode serialize failed")
}

/// BincodeRow 转为 Row
fn bincode_row_to_row(bc: BincodeRow) -> Row {
    let mut field_names = Vec::with_capacity(bc.values.len());
    let mut values = SmallVec::with_capacity(bc.values.len());
    for (k, v) in bc.values {
        field_names.push(k);
        values.push(CompactValue::from_json_value(v));
    }
    Row {
        key: bc.key,
        field_names: Arc::new(field_names),
        values,
    }
}

/// BincodeRow 转为 Row（使用共享字段名）
pub(crate) fn bincode_row_to_row_shared(bc: BincodeRow, shared_fn: &Arc<Vec<String>>) -> Row {
    let values: SmallVec<[CompactValue; 8]> = bc
        .values
        .into_iter()
        .map(|(_, v)| CompactValue::from_json_value(v))
        .collect();
    Row::with_shared_fields(bc.key, shared_fn.clone(), values)
}

/// 解码 bincode 值
#[inline]
pub(crate) fn decode_bincode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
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
        6 | 7 => None, // Array/Object
        _ => None,
    }
}

/// 快速 scan 路径
pub(crate) fn fast_scan_values(key: i64, value_bincode: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if value_bincode.len() < 8 {
        return None;
    }
    let vec_len = u64::from_le_bytes(value_bincode[0..8].try_into().unwrap()) as usize;
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(vec_len);
    for _ in 0..vec_len {
        if value_bincode.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(value_bincode[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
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

/// 完整格式快速 scan
pub(crate) fn fast_scan_row(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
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

/// V2 格式序列化
pub(crate) fn serialize_row_v2(row: &Row, field_names: &[String]) -> Vec<u8> {
    let num_fields = field_names.len();
    let mut bitmap: u64 = 0;
    let mut values_buf = Vec::with_capacity(64);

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

/// V2 格式快速 scan 解码
#[inline]
pub(crate) fn fast_scan_values_v2(key: i64, data: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            pos += consumed;
            values.push(val);
        } else {
            values.push(CompactValue::Null);
        }
    }

    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// V2 投影解码
pub(crate) fn fast_scan_values_v2_projected(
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
                let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
                values.push(val);
                pos += consumed;
            } else {
                let consumed = skip_value(&data[pos..])?;
                pos += consumed;
            }
        }
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// V1 投影解码
pub(crate) fn fast_scan_values_v1_projected(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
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
    let mut values = SmallVec::with_capacity(field_indices.len());
    for i in 0..vec_len {
        if data.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        if i <= max_idx && is_target[i] {
            let (val, consumed) = decode_bincode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        } else {
            let consumed = super::utils::skip_bincode_value(&data[pos..])?;
            pos += consumed;
        }
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// 格式感知投影反序列化
#[inline(never)]
pub(crate) fn deserialize_row_projected_opt(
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

/// JSON 字段匹配回退
#[cold]
pub(crate) fn raw_field_matches_json(
    bytes: &[u8],
    field: &str,
    _filter_cv: &CompactValue,
    op: &FilterOp,
) -> bool {
    if let Some(field_val) = super::utils::extract_field_from_json(bytes, field) {
        crate::storage::pks_backend::eval_filter_op(&CompactValue::from_json_value(field_val), op)
    } else {
        false
    }
}

/// 原始二进制字段匹配
pub(crate) fn raw_field_matches_binary(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..];
        if data.len() < 16 {
            return false;
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return false,
        };
        if (bitmap >> field_idx) & 1 == 0 {
            return matches!(op, FilterOp::IsNull(true));
        }
        let mut pos = 16;
        for i in 0..field_idx {
            if (bitmap >> i) & 1 == 1 {
                if let Some(size) = skip_value(&data[pos..]) {
                    pos += size;
                } else {
                    return false;
                }
            }
        }
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return false,
        };
        let mut filter_bytes = Vec::new();
        encode_value_to_bytes(filter_cv, &mut filter_bytes);
        eval_filter_binary(&data[pos..], &filter_bytes, op_code)
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let data = &bytes[1..];
        if data.len() < 8 {
            return false;
        }
        let mut pos = 8;
        let (vec_len, len_size) = match super::utils::read_bincode_u64(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += len_size;

        for _ in 0..vec_len {
            let (name_len, len_size) = match super::utils::read_bincode_u64(&data[pos..]) {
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
                let (field_cv, _) = match decode_value_from_bytes_bincode(&data[pos..]) {
                    Some(v) => v,
                    None => return false,
                };
                let mut field_bytes = Vec::new();
                let mut filter_bytes = Vec::new();
                encode_value_to_bytes(&field_cv, &mut field_bytes);
                encode_value_to_bytes(filter_cv, &mut filter_bytes);
                let op_code = match op {
                    FilterOp::Eq(_) => 0,
                    FilterOp::Ne(_) => 1,
                    FilterOp::Gt(_) => 2,
                    FilterOp::Gte(_) => 3,
                    FilterOp::Lt(_) => 4,
                    FilterOp::Lte(_) => 5,
                    _ => return false,
                };
                return eval_filter_binary(&field_bytes, &filter_bytes, op_code);
            } else {
                if let Some(size) = super::utils::skip_bincode_value(&data[pos..]) {
                    pos += size;
                } else {
                    return false;
                }
            }
        }
        false
    } else {
        raw_field_matches_json(bytes, field, filter_cv, op)
    }
}

/// Bincode 行结构
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BincodeRow {
    key: i64,
    values: Vec<(String, Value)>,
}
