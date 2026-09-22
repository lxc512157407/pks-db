/// 快速扫描解码模块
///
/// 提供 V2 格式和自描述格式的快速 scan 解码、投影解码等功能，
/// 用于全表扫描和投影查询的高效路径。
/// 铁律一合规：所有解码路径均使用 CompactValue 二进制编码。
use pks_common::binary_codec::{FORMAT_V2, decode_value_from_bytes, skip_value};
use crate::bitcask::format::FORMAT_BINCODE;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use smallvec::SmallVec;
use std::sync::Arc;

use super::types::{decode_self_describing_payload, project_fields_from_self_describing};

/// 完整格式快速 scan（bytes 含格式标识）
#[doc(hidden)]
pub fn fast_scan_row(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        FORMAT_BINCODE if bytes.len() > 13 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
            decode_self_describing_payload(key, &bytes[9..], shared_fn)
        }
        FORMAT_V2 if bytes.len() >= 17 => {
            // 修复 off-by-one bug：V2 格式最小为 FORMAT_V2(1) + key(8) + bitmap(8) = 17 字节，
            // bitmap=0 时 payload 为空，>17 会拒绝合法的全 null 记录。
            let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
            fast_scan_values_v2(key, &bytes[9..], shared_fn)
        }
        _ => None,
    }
}

/// V2 格式快速 scan 解码（data 不含格式标识和 key）
#[inline]
#[doc(hidden)]
pub fn fast_scan_values_v2(key: i64, data: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    for i in 0..num_fields {
        // V2 bitmap 是 u64，最多 64 位。i >= 64 时无法表达，字段按 Null 处理。
        // 这同时防御畸形/恶意数据：旧实现对 i>=64 执行 (bitmap >> i) 会
        // debug panic / release 读错 bit，构成 DoS 与数据损坏风险。
        let present = i < 64 && (bitmap >> i) & 1 == 1;
        if present {
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            pos += consumed;
            values.push(val);
        } else {
            values.push(CompactValue::Null);
        }
    }

    Some(Row::with_shared_fields(key, shared_fn.clone(), values))
}

/// P2: V3 格式解码——无 tag，按 field_types 直读 raw LE
/// data 布局: [bitmap 8B][raw values in field order]
#[doc(hidden)]
pub fn fast_scan_values_v3(
    key: i64,
    data: &[u8],
    shared_fn: &Arc<Vec<String>>,
    field_types: &[pks_common::entity::FieldType],
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    // 按 field_types 直读，无 tag
    for i in 0..num_fields {
        let cv = decode_v3_field(i, bitmap, data, &mut pos, field_types)?;
        values.push(cv);
    }

    Some(Row::with_shared_fields(key, shared_fn.clone(), values))
}

/// V3 单字段解码：bitmap 位为 0（或越界）返回 `Null`；按 `field_types` 直读裸字节。
/// 返回 `None` 表示数据畸形，整体解码失败。
fn decode_v3_field(
    i: usize,
    bitmap: u64,
    data: &[u8],
    pos: &mut usize,
    field_types: &[pks_common::entity::FieldType],
) -> Option<CompactValue> {
    let present = i < 64 && (bitmap >> i) & 1 == 1;
    if !present {
        return Some(CompactValue::Null);
    }
    let ft = field_types
        .get(i)
        .cloned()
        .unwrap_or(pks_common::entity::FieldType::String);
    decode_v3_typed(ft, data, pos)
}

/// 按字段类型解码一个值，原地推进 `*pos`；越界字段返回 `Null`。
fn decode_v3_typed(
    ft: pks_common::entity::FieldType,
    data: &[u8],
    pos: &mut usize,
) -> Option<CompactValue> {
    let cv = match ft {
        pks_common::entity::FieldType::I64 => read_8_le(data, pos)
            .map(|b| CompactValue::I64(i64::from_le_bytes(b)))
            .unwrap_or(CompactValue::Null),
        pks_common::entity::FieldType::F64 => read_8_le(data, pos)
            .map(|b| CompactValue::F64(f64::from_le_bytes(b)))
            .unwrap_or(CompactValue::Null),
        pks_common::entity::FieldType::Bool => {
            if *pos < data.len() {
                let val = data[*pos] != 0;
                *pos += 1;
                CompactValue::Bool(val)
            } else {
                CompactValue::Null
            }
        }
        _ => decode_v3_string(data, pos)?,
    };
    Some(cv)
}

/// 读取 8 字节小端定长值；成功时推进 `*pos`，越界返回 `None`（调用方降级为 `Null`）。
fn read_8_le(data: &[u8], pos: &mut usize) -> Option<[u8; 8]> {
    if *pos + 8 <= data.len() {
        let bytes = data[*pos..*pos + 8].try_into().ok()?;
        *pos += 8;
        Some(bytes)
    } else {
        None
    }
}

/// 解码 String/Json 变长值（4B len + bytes）。长度前缀/载荷越界返回 `Null`，
/// UTF-8 非法返回 `None` 终止整体解码（与 V3 原语义一致）。
fn decode_v3_string(data: &[u8], pos: &mut usize) -> Option<CompactValue> {
    if *pos + 4 > data.len() {
        return Some(CompactValue::Null);
    }
    let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().ok()?) as usize;
    *pos += 4;
    if *pos + len > data.len() {
        return Some(CompactValue::Null);
    }
    let s = std::str::from_utf8(&data[*pos..*pos + len]).ok()?;
    *pos += len;
    Some(
        pks_common::value::SmallStr::new(s)
            .map(CompactValue::SmallStr)
            .unwrap_or_else(|| CompactValue::String(s.to_string())),
    )
}

/// V2 投影解码（data 不含格式标识和 key）
#[doc(hidden)]
pub fn fast_scan_values_v2_projected(
    key: i64,
    data: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().ok()?);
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
        // 16-🟠-1: 与 fast_scan_values_v2 (:51) 一致的 i<64 守卫。num_fields 可能 > 64
        // （schema 演化），shift >= 64 时 debug panic / release 读错 bit。
        if i < 64 && (bitmap >> i) & 1 == 1 {
            if (target_set >> i) & 1 == 1 {
                let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
                values.push(val);
                pos += consumed;
            } else {
                let consumed = skip_value(&data[pos..])?;
                pos += consumed;
            }
        } else if (target_set >> i) & 1 == 1 {
            // 7-🔴-4: bitmap=0（NULL，含 i>=64 越界位）的投影列压 Null 占位——
            // 否则 values 稀疏化与 projected_fn 错位（缺列窜值/类型错配落 null）。
            values.push(CompactValue::Null);
        }
    }
    Some(Row::with_shared_fields(key, projected_fn.clone(), values))
}

/// V3 投影解码的按类型跳过：仅推进 `*pos`，不构建 CompactValue。
/// 字节宽度与 `encode_v3_value`/`decode_v3_typed` 的编码映射严格一致
/// （I64/U64/F64 → 8B；Bool → 1B；其余运行时均为 SmallStr/String/Json → 4B len + bytes）。
/// 越界返回 `None`（数据畸形，整体解码失败）。
pub(super) fn skip_v3_typed(ft: &pks_common::entity::FieldType, data: &[u8], pos: &mut usize) -> Option<()> {
    use pks_common::entity::FieldType;
    match ft {
        FieldType::I64 | FieldType::F64 => {
            if *pos + 8 <= data.len() {
                *pos += 8;
                Some(())
            } else {
                None
            }
        }
        FieldType::Bool => {
            if *pos < data.len() {
                *pos += 1;
                Some(())
            } else {
                None
            }
        }
        _ => decode_v3_string_size(data, pos).map(|_| ()),
    }
}

/// 读取变长字符串的 4B 长度前缀并推进 `*pos` 到载荷末尾（不读载荷内容）。
/// 返回 `Some(())` 表示跳过成功；越界返回 `None`。
pub(super) fn decode_v3_string_size(data: &[u8], pos: &mut usize) -> Option<()> {
    if *pos + 4 > data.len() {
        return None;
    }
    let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().ok()?) as usize;
    let end = pos.checked_add(4)?.checked_add(len)?;
    if end <= data.len() {
        *pos = end;
        Some(())
    } else {
        None
    }
}

/// P2: V3 投影解码——bitmap + field_types 直读，仅解码目标字段，其余按类型跳过字节。
/// data 布局: [bitmap 8B][raw values in field order]（不含格式标识和 key）。
///
/// 修复前 `deserialize_row_projected_opt` 无 V3 分支：schema-aware 写入（有注册
/// schema 时 `serialize_row_safe` 的常态路径）产出的 FORMAT_V3 行在投影扫描中
/// 被 `_ => None` 静默丢弃 → `scan_projected` 恒返回 0 行（DataFusion 带投影的
/// SELECT 全部查不到数据，全表 scan 正常）。
#[doc(hidden)]
pub fn fast_scan_values_v3_projected(
    key: i64,
    data: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_types: &[pks_common::entity::FieldType],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let num_fields = full_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(field_indices.len());
    let target_set: u64 = field_indices
        .iter()
        .filter(|&&i| i < 64)
        .fold(0u64, |acc, &i| acc | (1u64 << i));
    for i in 0..num_fields {
        // bitmap 位为 0 → 无字节占位，无需解码/跳过；但投影列必须压 Null 占位
        //（7-🔴-4：缺占位会让 values 与 projected_fn 错位——缺列窜值/类型错配落 null）。
        let present = i < 64 && (bitmap >> i) & 1 == 1;
        if !present {
// 🔴 BATCH-11 修复（2026-09-21）：i ≥ 64 时 target_set >> i 会 overflow panic
        // （myisam.slt 等大字段表触发 num_fields > 64 → shift overflow——此前一直
        // 潜伏，BATCH-11 接入 101 文件 MySQL 语料时被我撞出）。与 line 284 同款
        // i < 64 守卫：超出位图范围按"不在 target 投影内"处理（投影列超 64 已是
        // 协议外，但不应 panic）。
        if i < 64 && (target_set >> i) & 1 == 1 {
            values.push(CompactValue::Null);
        }
            continue;
        }
        // 与 decode_v3_field 一致：field_types 缺项按 String 处理
        let ft = field_types
            .get(i)
            .cloned()
            .unwrap_or(pks_common::entity::FieldType::String);
        if i < 64 && (target_set >> i) & 1 == 1 {
            let val = decode_v3_typed(ft, data, &mut pos)?;
            values.push(val);
        } else {
            skip_v3_typed(&ft, data, &mut pos)?;
        }
    }
    Some(Row::with_shared_fields(key, projected_fn.clone(), values))
}

/// 格式感知投影反序列化（bytes 含格式标识）
///
/// V3 需要表 schema 的 `field_types` 做 typeless 直读，由调用方
/// （`scan_projected_impl`）从 entity_graph 取出后传入。
#[inline(never)]
#[doc(hidden)]
pub fn deserialize_row_projected_opt(
    bytes: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_types: &[pks_common::entity::FieldType],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        FORMAT_V2 if bytes.len() > 9 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
            fast_scan_values_v2_projected(key, &bytes[9..], full_fn, field_indices, projected_fn)
        }
        pks_common::binary_codec::FORMAT_V3 if bytes.len() > 17 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
            fast_scan_values_v3_projected(
                key,
                &bytes[9..],
                full_fn,
                field_types,
                field_indices,
                projected_fn,
            )
        }
        FORMAT_BINCODE if bytes.len() > 13 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
            project_fields_from_self_describing(key, &bytes[9..], field_indices, projected_fn)
        }
        _ => None,
    }
}
