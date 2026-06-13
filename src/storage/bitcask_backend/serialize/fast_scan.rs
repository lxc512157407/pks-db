/// 快速扫描解码模块
///
/// 提供 V1/V2 格式的快速 scan 解码、投影解码等功能，
/// 用于全表扫描和投影查询的高效路径。
use crate::storage::binary_codec::{
    decode_value_from_bytes, skip_value, FORMAT_V2,
};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use smallvec::SmallVec;
use std::sync::Arc;

use super::types::BincodeRow;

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
            let consumed = super::super::utils::skip_bincode_value(&data[pos..])?;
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
