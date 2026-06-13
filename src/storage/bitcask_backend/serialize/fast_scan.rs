/// 快速扫描解码模块
///
/// 提供 V2 格式和自描述格式的快速 scan 解码、投影解码等功能，
/// 用于全表扫描和投影查询的高效路径。
/// 铁律一合规：所有解码路径均使用 CompactValue 二进制编码。
use crate::storage::binary_codec::{
    decode_value_from_bytes, skip_value, FORMAT_V2,
};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use smallvec::SmallVec;
use std::sync::Arc;

use super::types::{
    decode_self_describing_payload,
    project_fields_from_self_describing,
};

/// 解码旧 bincode 值格式（仅用于向后兼容已存储的旧数据）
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

/// 完整格式快速 scan（bytes 含格式标识）
pub(crate) fn fast_scan_row(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        FORMAT_BINCODE if bytes.len() > 13 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            decode_self_describing_payload(key, &bytes[9..], shared_fn)
        }
        FORMAT_V2 if bytes.len() > 17 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            fast_scan_values_v2(key, &bytes[9..], shared_fn)
        }
        _ => None,
    }
}

/// V2 格式快速 scan 解码（data 不含格式标识和 key）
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

/// V2 投影解码（data 不含格式标识和 key）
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

/// 自描述格式投影解码（data 是 payload，不含格式标识和 key）
pub(crate) fn fast_scan_values_v1_projected(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    project_fields_from_self_describing(key, data, field_indices, projected_fn)
}

/// 格式感知投影反序列化（bytes 含格式标识）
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
        FORMAT_BINCODE if bytes.len() > 13 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            project_fields_from_self_describing(key, &bytes[9..], field_indices, projected_fn)
        }
        _ => None,
    }
}
