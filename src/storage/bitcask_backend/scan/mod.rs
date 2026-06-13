/// Bitcask 后端扫描操作模块
///
/// 提供全表扫描、投影扫描、过滤扫描、范围扫描等功能。
/// 模块拆分为：
/// - `basic_scan`: 全表扫描和投影扫描
/// - `filtered_scan`: 过滤扫描
/// - `range_scan`: 范围扫描和辅助操作
mod basic_scan;
mod filtered_scan;
mod range_scan;

use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::bitcask_backend::serialize::{bincode_row_to_row_shared, deserialize_row_json};
use crate::storage::binary_codec::decode_value_from_bytes;
use crate::storage::binary_codec::FORMAT_V2;
use crate::storage::pks_backend::{CompactValue, Row};
use smallvec::SmallVec;
use std::sync::Arc;

/// V2 格式快速 scan 解码（scan 模块内部使用）
pub(crate) fn fast_scan_values_v2_for_scan(
    key: i64,
    data: &[u8],
    shared_fn: &Arc<Vec<String>>,
) -> Option<Row> {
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

/// 共享字段名反序列化（内部用）
pub(crate) fn deserialize_row_shared_internal(
    bytes: &[u8],
    shared_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2_for_scan(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        if let Ok(bc) = bincode::deserialize::<crate::storage::bitcask_backend::serialize::BincodeRow>(&bytes[1..]) {
            return Some(bincode_row_to_row_shared(bc, shared_fn));
        }
    }
    deserialize_row_json(bytes)
}
