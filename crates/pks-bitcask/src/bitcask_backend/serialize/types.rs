/// 序列化共享类型和自描述行编解码
///
/// 铁律一合规：FORMAT_BINCODE 格式不再使用 bincode crate + serde_json::Value，
/// 改为手动二进制编码，直接使用 CompactValue 的二进制表示。
///
/// VLog 格式：`[FORMAT_BINCODE 1B][key 8B][payload]`
/// payload 格式：
///   [4]  num_fields: u32 LE
///   for each field:
///     [2]  name_len: u16 LE
///     [N]  name: utf8_bytes
///     encode_value_to_bytes(value)  — 与 V2 格式一致的 CompactValue 编码
use pks_common::binary_codec::{
    decode_value_from_bytes, encode_value_to_bytes, eval_filter_binary, skip_value,
};
use pks_common::value::CompactValue;
use pks_common::value::Row;
use smallvec::SmallVec;
use std::sync::Arc;

/// 编码自描述行 payload（不含格式标识和 key，与 V2 格式对齐）
///
/// Row 的序列化结果：`[FORMAT_BINCODE][key 8B][此函数返回的 payload]`
pub fn encode_self_describing_payload(row: &Row) -> Vec<u8> {
    let mut buf = Vec::with_capacity(48);
    // num_fields
    let num_fields = row.field_names.len().min(u32::MAX as usize) as u32;
    buf.extend_from_slice(&num_fields.to_le_bytes());
    // fields
    for (i, name) in row.field_names.iter().enumerate() {
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len().min(u16::MAX as usize) as u16;
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&name_bytes[..name_len as usize]);
        // value
        let val = row.values.get(i).unwrap_or(&CompactValue::Null);
        encode_value_to_bytes(val, &mut buf);
    }
    buf
}

/// 解码自描述行 payload（key 由调用方传入）
///
/// payload 不含格式标识和 key，与 V2 格式的 bitmap+values 对齐。
pub fn decode_self_describing_payload(
    key: i64,
    data: &[u8],
    shared_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 4 {
        return None;
    }
    let num_fields = u32::from_le_bytes(data[0..4].try_into().ok()?) as usize;
    let mut pos = 4;

    // 防 OOM/DoS：num_fields 来自不可信 payload，未校验会让下面的 with_capacity 直接分配
    // 巨量内存（每字段至少 2 字节 name_len，num_fields 注入 u32::MAX 即数十 GB，曾导致测试进程
    // STATUS_STACK_BUFFER_OVERRUN 崩溃/蓝屏）。与 binary_codec/decoding.rs 同形的已修地雷。
    const MAX_FIELDS: usize = 1 << 20; // 1M 字段，远超真实行宽
    if num_fields > MAX_FIELDS || num_fields > (data.len() - pos) / 2 {
        return None;
    }

    let use_shared = num_fields == shared_fn.len();
    let mut values = SmallVec::with_capacity(num_fields);
    let field_names: Arc<Vec<String>> = if use_shared {
        // shared_fn 匹配，跳过内嵌字段名
        for _ in 0..num_fields {
            if pos + 2 > data.len() {
                return None;
            }
            let name_len = u16::from_le_bytes(data[pos..pos + 2].try_into().ok()?) as usize;
            pos += 2;
            // 越界检查：损坏 payload 声称大 name_len 但 data 不足时优雅返回 None，
            // 与下方 non-shared 分支保持一致，避免 &data[pos..] 越界 panic（铁律 9）。
            if pos + name_len > data.len() {
                return None;
            }
            pos += name_len;
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        }
        shared_fn.clone()
    } else {
        // shared_fn 不匹配，使用内嵌字段名
        let mut names = Vec::with_capacity(num_fields);
        for _ in 0..num_fields {
            if pos + 2 > data.len() {
                return None;
            }
            let name_len = u16::from_le_bytes(data[pos..pos + 2].try_into().ok()?) as usize;
            pos += 2;
            if pos + name_len > data.len() {
                return None;
            }
            let name = std::str::from_utf8(&data[pos..pos + name_len])
                .ok()?
                .to_string();
            pos += name_len;
            names.push(name);
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        }
        Arc::new(names)
    };

    Some(Row {
        key,
        field_names,
        values,
        system_values: std::collections::HashMap::new(),
     })
}

/// 在自描述行 payload 中查找指定字段并匹配过滤条件
///
/// data 是 payload（不含格式标识和 key）。
/// 返回 true 表示匹配。
pub fn match_field_in_self_describing(
    data: &[u8],
    target_field: &str,
    filter_cv: &CompactValue,
    op_code: u8,
) -> bool {
    if data.len() < 4 {
        return false;
    }
    let num_fields = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let mut pos = 4;

    let mut filter_bytes = Vec::new();
    encode_value_to_bytes(filter_cv, &mut filter_bytes);

    for _ in 0..num_fields {
        if pos + 2 > data.len() {
            return false;
        }
        let name_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + name_len > data.len() {
            return false;
        }
        let name_matches = &data[pos..pos + name_len] == target_field.as_bytes();
        pos += name_len;

        if name_matches {
            return eval_filter_binary(&data[pos..], &filter_bytes, op_code);
        }

        // skip value
        let consumed = match skip_value(&data[pos..]) {
            Some(c) => c,
            None => return false,
        };
        pos += consumed;
    }
    false
}

/// 在自描述行 payload 中投影指定字段
///
/// data 是 payload（不含格式标识和 key）。
pub fn project_fields_from_self_describing(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 4 {
        return None;
    }
    let num_fields = u32::from_le_bytes(data[0..4].try_into().ok()?) as usize;
    let mut pos = 4;

    let max_idx = field_indices.iter().copied().max().unwrap_or(0);
    let mut is_target = vec![false; max_idx + 1];
    for &idx in field_indices {
        if idx <= max_idx {
            is_target[idx] = true;
        }
    }

    let mut values = SmallVec::with_capacity(field_indices.len());
    // 循环体内同时索引 is_target 和推进 pos，保留索引循环
    #[allow(clippy::needless_range_loop)]
    for i in 0..num_fields {
        if pos + 2 > data.len() {
            return None;
        }
        let name_len = u16::from_le_bytes(data[pos..pos + 2].try_into().ok()?) as usize;
        pos += 2 + name_len;

        if i <= max_idx && is_target[i] {
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        } else {
            let consumed = skip_value(&data[pos..])?;
            pos += consumed;
        }
    }

    Some(Row::with_shared_fields(key, projected_fn.clone(), values))
}
