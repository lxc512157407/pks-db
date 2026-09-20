/// 行级序列化/反序列化编解码
///
/// 提供Row 的序列化（自描述二进制 / V2 格式）和反序列化功能。
/// 铁律一合规：所有格式均使用 CompactValue 二进制编码，不使用 serde_json::Value。
///
/// VLog 格式：`[fmt 1B][key 8B][payload]`
/// - V2 payload: bitmap(8B) + values
/// - 自描述 payload: num_fields(4B) + [name_len(2B) + name + value] × N
use pks_common::binary_codec::FORMAT_V2;
use crate::bitcask::format::FORMAT_BINCODE;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use serde_json::Value;
use std::sync::Arc;

use super::types::decode_self_describing_payload;

/// 序列化 Row（根据 schema 选择 V2 或自描述格式）
///
/// P4.R1：直接复用 row.field_names 作为 schema，避免依赖全局 entity_graph。
/// row.field_names 在 insert 路径已由 get_field_names(table, &self.entity_graph) 填充，
/// 此处无需再次查询实例级注册表。
///
/// **注意**：此函数假设反序列化时能获取到与序列化时一致的 schema。
/// 对于 schema 未注册的表（field_names 由数据推断而来），
/// 应使用 [`serialize_row_safe`] 强制自描述格式，避免 rollback/重启后丢字段。
// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试，与 fast_scan 同模式
#[doc(hidden)]
pub fn serialize_row(row: &Row, _table: &str) -> Vec<u8> {
    serialize_row_inner(row, true)
}

/// 序列化 Row（schema-aware 安全版本）
///
/// V2 格式（bitmap）依赖外部 schema 反序列化。当 `schema_available=false` 时，
/// 即使 `row.field_names` 非空（可能由 `hashmap_to_row` 从数据推断而来），
/// 也强制使用自描述格式（FORMAT_BINCODE），确保字段名内嵌于字节流中，
/// rollback/重启后无需外部 schema 即可正确恢复。
// 铁律 10 调查结论：已被 insert/update 路径调用（schema-aware 序列化）。
// 当表无注册 schema 时，调用方传 schema_available=false 强制自描述格式，
// 避免 rollback/重启后 V2 格式因无 schema 而丢字段名。
// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试
#[doc(hidden)]
pub fn serialize_row_safe(row: &Row, schema_available: bool) -> Vec<u8> {
    serialize_row_inner(row, schema_available)
}

fn serialize_row_inner(row: &Row, schema_available: bool) -> Vec<u8> {
    serialize_values_inner(
        row.key,
        row.field_names.as_slice(),
        row.values.as_slice(),
        schema_available,
    )
}

/// 零 clone 批量序列化：直接接受 field_names + values 引用，不构造 Row
///
/// 用于 insert_many_binary_impl 快路径，避免每行 clone field_names 和 values。
#[doc(hidden)]
pub fn serialize_values_safe(
    key: i64,
    field_names: &[String],
    values: &[CompactValue],
    schema_available: bool,
) -> Vec<u8> {
    serialize_values_inner(key, field_names, values, schema_available)
}

fn serialize_values_inner(
    key: i64,
    field_names: &[String],
    values: &[CompactValue],
    schema_available: bool,
) -> Vec<u8> {
    if field_names.is_empty() || !schema_available || field_names.len() > 64 {
        encode_self_describing(key, field_names, values)
    } else {
        encode_v3(key, field_names, values)
    }
}

/// 自描述格式（无 schema）：每个 value 带 1B tag + 字段名。W7: 直接写进 data。
fn encode_self_describing(key: i64, field_names: &[String], values: &[CompactValue]) -> Vec<u8> {
    let num_fields = field_names.len().min(u32::MAX as usize) as u32;
    // 先 push tag + key，再写 field count + names + values
    let mut data = Vec::with_capacity(64);
    data.push(FORMAT_BINCODE);
    data.extend_from_slice(&key.to_le_bytes());
    data.extend_from_slice(&num_fields.to_le_bytes());
    for (i, name) in field_names.iter().enumerate() {
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len().min(u16::MAX as usize) as u16;
        data.extend_from_slice(&name_len.to_le_bytes());
        data.extend_from_slice(&name_bytes[..name_len as usize]);
        let val = values.get(i).unwrap_or(&CompactValue::Null);
        pks_common::binary_codec::encode_value_to_bytes(val, &mut data);
    }
    data
}

/// V3 schema 驱动格式——有 schema 时省掉每 value 的 1B tag。
/// payload: [FORMAT_V3 1B][key 8B][bitmap 8B][raw values in field order]
fn encode_v3(key: i64, field_names: &[String], values: &[CompactValue]) -> Vec<u8> {
    let num_fields = field_names.len();
    let (bitmap, est_val_size) = compute_v3_bitmap(values, num_fields);
    let mut data = Vec::with_capacity(1 + 8 + 8 + est_val_size);
    data.push(pks_common::binary_codec::FORMAT_V3);
    data.extend_from_slice(&key.to_le_bytes());
    data.extend_from_slice(&bitmap.to_le_bytes());
    // 按 CompactValue 运行时类型直接写裸字节（无 tag）
    for (i, val) in values.iter().enumerate() {
        if i >= num_fields {
            break;
        }
        if val.is_null() {
            continue;
        }
        encode_v3_value(val, &mut data);
    }
    data
}

/// 计算 V3 非空位 bitmap 与预估 value 字节大小（用于预分配容量）。
fn compute_v3_bitmap(values: &[CompactValue], num_fields: usize) -> (u64, usize) {
    let mut bitmap: u64 = 0;
    let mut est_val_size = 0usize;
    for (i, val) in values.iter().enumerate() {
        if i >= num_fields {
            break;
        }
        if !val.is_null() {
            if i < 64 {
                bitmap |= 1u64 << i;
            } else {
                bitmap |= 1u64 << 63;
            }
            est_val_size += val.encoded_size_hint();
        }
    }
    (bitmap, est_val_size)
}

/// 按 CompactValue 运行时类型把单个非空值写成 V3 裸字节（无 tag）。
fn encode_v3_value(val: &CompactValue, data: &mut Vec<u8>) {
    match val {
        CompactValue::I64(v) => data.extend_from_slice(&v.to_le_bytes()),
        CompactValue::U64(v) => data.extend_from_slice(&v.to_le_bytes()),
        CompactValue::F64(v) => data.extend_from_slice(&v.to_le_bytes()),
        CompactValue::Bool(v) => data.push(*v as u8),
        CompactValue::SmallStr(s) => {
            let bytes = s.as_str().as_bytes();
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        CompactValue::String(s) => {
            let bytes = s.as_bytes();
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        CompactValue::Json(v) => {
            let s = v.to_string();
            let bytes = s.as_bytes();
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        // plan28：定点数 buffer 线格式 = canonical 字符串字节（与 SmallStr 同构，
        // ColKind::Str 解码回字符串），不带 16B 裸 i128——保住 V3 兼容
        CompactValue::Decimal128(v, scale) => {
            let s = pks_common::decimal::format_decimal_i128(*v, *scale);
            let bytes = s.as_bytes();
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(bytes);
        }
        // batch-3：向量 = len(4B, 字节数) + f32 LE 平铺（buffer 线格式与
        // Str/Bytes 同构 len+payload，ColKind::Bytes 解码回字节流）
        CompactValue::Vector(v) => {
            let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(&bytes);
        }
        CompactValue::Null => {}
    }
}

/// JSON 回退反序列化（仅在格式不匹配时的最后防线）
#[cold]
#[doc(hidden)]
pub fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    // H95 修复：用 serde_json::Value 反序列化（默认 BTreeMap，字母序确定），
    // 替代 HashMap<String, Value>（迭代顺序不确定，导致字段顺序不稳定）。
    // 这样即使配置改变，同一行数据反序列化后的字段顺序也保持一致。
    let map: serde_json::Map<String, Value> = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()?
        .as_object()
        .cloned()?;
    let mut field_names: Vec<String> = map.keys().cloned().collect();
    // H95: 显式排序，确保跨平台/跨配置下字段顺序确定
    field_names.sort();
    let values = field_names
        .iter()
        .map(|k| {
            map.get(k)
                .cloned()
                .map(CompactValue::from_json_value)
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    // B70: key 缺失或无效时返回 None，而不是静默使用 0 造成 key 碰撞
    let key = match map.get("key").and_then(|v| v.as_i64()) {
        Some(k) => k,
        None => {
            tracing::warn!("deserialize_row_json: no valid key field found in JSON; dropping the row");
            return None;
        }
    };
    Some(Row {
        key,
        field_names: Arc::new(field_names),
        values,
    })
}

/// 反序列化 Row（兼容旧调用：无 schema，V2 格式字段名降级为空）
///
/// P4.R1 注：此函数保留是为了不破坏 executor/backup_helpers 等外部调用方。
/// storage 层应优先使用 `deserialize_row_with_graph` 以获取正确字段名。
#[doc(hidden)]
pub fn deserialize_row(bytes: &[u8], _table: &str) -> Option<Row> {
    deserialize_row_with_schema(bytes, &Arc::new(Vec::new()))
}

/// 反序列化 Row（带实例级 entity_graph，storage 层使用）
///
/// P4.R1：通过 entity_graph 查询 schema，正确恢复 V2 格式的字段名。
// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试
#[doc(hidden)]
pub fn deserialize_row_with_graph(
    bytes: &[u8],
    table: &str,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // P2: V3 格式需要 field_types 做 typeless decode
    if bytes[0] == pks_common::binary_codec::FORMAT_V3 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        let shared_fn = super::super::utils::get_field_names(table, entity_graph);
        let field_types: Vec<pks_common::entity::FieldType> =
            pks_common::entity::registry::get_entity(entity_graph, table)
                .map(|e| e.fields.iter().map(|f| f.field_type.clone()).collect())
                .unwrap_or_default();
        return super::fast_scan::fast_scan_values_v3(key, &bytes[9..], &shared_fn, &field_types);
    }
    let shared_fn = super::super::utils::get_field_names(table, entity_graph);
    deserialize_row_with_schema(bytes, &shared_fn)
}

/// 预算版反序列化（T4 修复）：schema（字段名+类型）由调用方在扫描循环外取好传入，
/// 避免原 `deserialize_row_with_graph` 每行重复 `get_field_names`（Arc 新建 + N 个
/// String 克隆）+ `field_types` 全量克隆——60 万行热区 = 60 万次 schema 重建。
///
/// 语义与 `deserialize_row_with_graph` 完全一致（V3 typeless / V2 / 自描述三分支）；
/// `shared_fn`/`field_types` 传空时 V3 行按 String 兜底解码（同 graph 缺 schema 语义）。
#[doc(hidden)]
pub fn deserialize_row_prepared(
    bytes: &[u8],
    shared_fn: &Arc<Vec<String>>,
    field_types: &[pks_common::entity::FieldType],
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == pks_common::binary_codec::FORMAT_V3 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        return super::fast_scan::fast_scan_values_v3(key, &bytes[9..], shared_fn, field_types);
    }
    deserialize_row_shared(bytes, shared_fn)
}

/// 反序列化核心逻辑（根据 shared_fn 解析 V2 / 自描述格式）
fn deserialize_row_with_schema(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        return super::fast_scan::fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        return decode_self_describing_payload(key, &bytes[9..], shared_fn);
    }
    deserialize_row_json(bytes)
}

/// 共享字段名反序列化（完整 bytes 含格式标识）
#[doc(hidden)]
pub fn deserialize_row_shared(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        return super::fast_scan::fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        return decode_self_describing_payload(key, &bytes[9..], shared_fn);
    }
    deserialize_row_json(bytes)
}

/// V2 格式序列化
#[doc(hidden)]
pub fn serialize_row_v2(row: &Row, field_names: &[String]) -> Vec<u8> {
    let num_fields = field_names.len();
    let mut bitmap: u64 = 0;
    let mut values_buf = Vec::with_capacity(64);

    for (i, val) in row.values.iter().enumerate() {
        if i >= num_fields {
            break;
        }
        if !val.is_null() {
            // Bug fix: 防止移位溢出 — bitmap 只有 64 位，超过 64 个字段时使用最高位
            if i < 64 {
                bitmap |= 1u64 << i;
            } else {
                // 超过 64 个字段时，使用最高位标记（降级处理）
                bitmap |= 1u64 << 63;
            }
            pks_common::binary_codec::encode_value_to_bytes(val, &mut values_buf);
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
