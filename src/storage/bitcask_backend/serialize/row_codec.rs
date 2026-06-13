/// 行级序列化/反序列化编解码
///
/// 提供 Row 的序列化（V1 bincode / V2 格式）和反序列化功能。
use crate::storage::binary_codec::{
    encode_value_to_bytes, FORMAT_V2,
};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::types::BincodeRow;

/// 序列化 Row（根据 schema 选择 V2 或 V1 格式）
pub(crate) fn serialize_row(row: &Row, table: &str) -> Vec<u8> {
    let schema_fn = super::super::utils::get_field_names(table);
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
        let shared_fn = super::super::utils::get_field_names(table);
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return super::fast_scan::fast_scan_values_v2(key, &bytes[9..], &shared_fn);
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
        return super::fast_scan::fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        if let Ok(bc) = bincode::deserialize::<BincodeRow>(&bytes[1..]) {
            return Some(super::types::bincode_row_to_row_shared(bc, shared_fn));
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
pub(crate) fn bincode_row_to_row(bc: BincodeRow) -> Row {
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
