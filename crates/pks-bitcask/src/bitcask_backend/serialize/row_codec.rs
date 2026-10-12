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
use std::collections::HashMap;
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
    let mut data = serialize_values_inner(
        row.key,
        row.field_names.as_slice(),
        row.values.as_slice(),
        schema_available,
    );
    append_system_section(&mut data, &row.system_values);
    data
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

/// 系统段标记：追加在行字节**末尾**，承载 AI 原生系统列（`$vector` 等）。
/// 取值 0xFE，与三大格式标识（V2=0x02 / V3=0x03 / BINCODE=0x01）及值 tag
/// （0x00-0x08）均不冲突——它位于整行缓冲末尾，不被值解码器消费。
const SYSTEM_SECTION_MARKER: u8 = 0xFE;

// ===== plan64：行级提交戳段（与系统段同构的行尾旁路）=====

/// 戳段标记：`[0xFD][commit_ts u64 LE]`，追加在行字节末尾（系统段之后，
/// 若两段并存）。无戳行字节与旧格式逐位一致——旧库零迁移。
const STAMP_MARKER: u8 = 0xFD;

/// plan64：行字节末尾追加 commit_ts 戳段。
/// 幂等：已带戳的行重新打戳 = 覆盖旧戳（同 key 重写本就该换新戳）。
pub fn append_commit_stamp(data: &mut Vec<u8>, commit_ts: u64) {
    strip_commit_stamp(data);
    data.push(STAMP_MARKER);
    data.extend_from_slice(&commit_ts.to_le_bytes());
}

/// plan64：剥掉行字节末尾的戳段，返回戳值。无戳 = None（plan64 前旧数据）。
/// 从末尾定长探测（9B），不做全扫——戳段恒在缓冲末尾。
pub fn strip_commit_stamp(data: &mut Vec<u8>) -> Option<u64> {
    if data.len() < 9 || data[data.len() - 9] != STAMP_MARKER {
        return None;
    }
    let ts = u64::from_le_bytes(data[data.len() - 8..].try_into().ok()?);
    data.truncate(data.len() - 9);
    Some(ts)
}

/// plan64：只读探测戳值（不动缓冲）。无戳 = None。
pub fn peek_commit_stamp(data: &[u8]) -> Option<u64> {
    if data.len() < 9 || data[data.len() - 9] != STAMP_MARKER {
        return None;
    }
    let bytes: [u8; 8] = data[data.len() - 8..].try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// 将系统列（`$vector` 等）追加到行字节末尾。
///
/// 仅在非空时写入，保证"无系统列的行"字节与旧格式**逐位一致**（向后兼容、
/// 旧库升级无需迁移）。系统段格式：`[0xFE][count:u32][(key_len:u16 + key + value)*]`。
fn append_system_section(data: &mut Vec<u8>, system_values: &HashMap<String, CompactValue>) {
    if system_values.is_empty() {
        return;
    }
    data.push(SYSTEM_SECTION_MARKER);
    data.extend_from_slice(&(system_values.len() as u32).to_le_bytes());
    for (k, v) in system_values {
        let kb = k.as_bytes();
        data.extend_from_slice(&(kb.len() as u16).to_le_bytes());
        data.extend_from_slice(kb);
        pks_common::binary_codec::encode_value_to_bytes(v, data);
    }
}

/// 从整行字节（含格式标识）解析末尾系统段；无则空 `HashMap`。
///
/// 系统段严格位于缓冲**末尾**并以 `SYSTEM_SECTION_MARKER` 起始，故从右向左扫描，
/// 首个"恰好消费到缓冲结尾"的候选即真实系统段——内部值字节中的 0xFE 不会满足
/// 端锚定条件，天然免疫误判（碰撞概率趋近于零）。
fn parse_system_section(bytes: &[u8]) -> HashMap<String, CompactValue> {
    let n = bytes.len();
    let mut p = n;
    while p > 0 {
        p -= 1;
        if bytes[p] == SYSTEM_SECTION_MARKER {
            if let Some((map, len)) = try_parse_system_section(bytes, p) {
                if p + len == n {
                    return map;
                }
            }
        }
    }
    HashMap::new()
}

/// 尝试从 `start`（必须为 `SYSTEM_SECTION_MARKER`）解析系统段。
/// 成功返回 `(map, 总长)`，总长含 marker + count，便于端锚定校验。
fn try_parse_system_section(
    bytes: &[u8],
    start: usize,
) -> Option<(HashMap<String, CompactValue>, usize)> {
    let mut pos = start + 1;
    if pos + 4 > bytes.len() {
        return None;
    }
    let count = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
    pos += 4;
    // 每个条目至少消耗 3B（klen 2B + key ≥0B + value tag ≥1B）。若 count 超出剩余
    // 字节的理论上限，此 0xFE 必为行数据中的偶然字节而非真实系统段（端锚定校验
    // 之前的候选），直接拒绝——否则 with_capacity(u32 巨值) 会 OOM abort
    // （测试进程 0xc0000409 崩溃的根因）。
    if count > (bytes.len() - pos) / 3 {
        return None;
    }
    let mut map: HashMap<String, CompactValue> = HashMap::with_capacity(count);
    for _ in 0..count {
        if pos + 2 > bytes.len() {
            return None;
        }
        let klen = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?) as usize;
        pos += 2;
        if pos + klen > bytes.len() {
            return None;
        }
        let key = String::from_utf8(bytes[pos..pos + klen].to_vec()).ok()?;
        pos += klen;
        let (val, consumed) = pks_common::binary_codec::decode_value_from_bytes(&bytes[pos..])?;
        pos += consumed;
        map.insert(key, val);
    }
    Some((map, pos - start))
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
        system_values: std::collections::HashMap::new(),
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
    let mut row = if bytes[0] == pks_common::binary_codec::FORMAT_V3 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        let shared_fn = super::super::utils::get_field_names(table, entity_graph);
        let field_types: Vec<pks_common::entity::FieldType> =
            pks_common::entity::registry::get_entity(entity_graph, table)
                .map(|e| e.fields.iter().map(|f| f.field_type.clone()).collect())
                .unwrap_or_default();
        super::fast_scan::fast_scan_values_v3(key, &bytes[9..], &shared_fn, &field_types)?
    } else {
        let shared_fn = super::super::utils::get_field_names(table, entity_graph);
        deserialize_row_with_schema(bytes, &shared_fn)?
    };
    row.system_values = parse_system_section(bytes);
    Some(row)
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
    let mut row = if bytes[0] == pks_common::binary_codec::FORMAT_V3 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        super::fast_scan::fast_scan_values_v3(key, &bytes[9..], shared_fn, field_types)?
    } else {
        deserialize_row_shared(bytes, shared_fn)?
    };
    row.system_values = parse_system_section(bytes);
    Some(row)
}

/// 反序列化核心逻辑（根据 shared_fn 解析 V2 / 自描述格式）
fn deserialize_row_with_schema(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    let mut row = if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        super::fast_scan::fast_scan_values_v2(key, &bytes[9..], shared_fn)?
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        decode_self_describing_payload(key, &bytes[9..], shared_fn)?
    } else {
        deserialize_row_json(bytes)?
    };
    row.system_values = parse_system_section(bytes);
    Some(row)
}

/// 共享字段名反序列化（完整 bytes 含格式标识）
#[doc(hidden)]
pub fn deserialize_row_shared(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    let mut row = if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        super::fast_scan::fast_scan_values_v2(key, &bytes[9..], shared_fn)?
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().ok()?);
        decode_self_describing_payload(key, &bytes[9..], shared_fn)?
    } else {
        deserialize_row_json(bytes)?
    };
    row.system_values = parse_system_section(bytes);
    Some(row)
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

#[cfg(test)]
mod system_section_tests {
    use super::*;
    use pks_common::value::extract_system_columns;
    use pks_common::value::CompactValue;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn make_row_with_vector() -> Row {
        let mut sys = HashMap::new();
        sys.insert(
            "$vector".to_string(),
            CompactValue::Vector(vec![0.5f32, -1.0, 2.5, 3.25].into_boxed_slice()),
        );
        Row {
            key: 42,
            field_names: Arc::new(vec!["a".to_string(), "b".to_string()]),
            values: smallvec::smallvec![
                CompactValue::I64(1),
                CompactValue::String("x".to_string())
            ],
            system_values: sys,
        }
    }

    #[test]
    fn system_section_roundtrip_vector() {
        let row = make_row_with_vector();
        let bytes = serialize_row_safe(&row, true);
        // 末尾系统段必须被解析出来（端锚定，0xFE 起始）
        let parsed = parse_system_section(&bytes);
        assert_eq!(parsed.len(), 1);
        match parsed.get("$vector").expect("vector present") {
            CompactValue::Vector(v) => assert_eq!(v.as_ref(), &[0.5f32, -1.0, 2.5, 3.25]),
            other => panic!("expected Vector, got {:?}", other),
        }
        // 经通用反序列化入口也能还原（V3 默认格式，须走 V3 能力的入口）
        let decoded = deserialize_row_prepared(
            &bytes,
            &Arc::new(vec!["a".to_string(), "b".to_string()]),
            &[],
        )
        .expect("decode");
        assert_eq!(decoded.key, 42);
        assert_eq!(decoded.values.len(), 2);
        match decoded.system_values.get("$vector").expect("vector present") {
            CompactValue::Vector(v) => assert_eq!(v.as_ref(), &[0.5f32, -1.0, 2.5, 3.25]),
            other => panic!("expected Vector after decode, got {:?}", other),
        }
    }

    #[test]
    fn no_system_section_when_empty() {
        let row = Row {
            key: 7,
            field_names: Arc::new(vec!["a".to_string()]),
            values: smallvec::smallvec![CompactValue::I64(9)],
            system_values: HashMap::new(),
        };
        let bytes = serialize_row_safe(&row, true);
        // 无系统列 → 末尾不应有系统段（字节与旧格式逐位一致）
        assert!(parse_system_section(&bytes).is_empty());
        let decoded = deserialize_row_prepared(&bytes, &Arc::new(vec!["a".to_string()]), &[])
            .expect("decode");
        assert!(decoded.system_values.is_empty());
        // 主负载末尾字节不应为系统段标记
        assert_ne!(*bytes.last().unwrap(), SYSTEM_SECTION_MARKER);
    }

    #[test]
    fn extract_system_columns_from_json() {
        let mut map = HashMap::new();
        map.insert("title".to_string(), serde_json::json!("hello"));
        map.insert(
            "$vector".to_string(),
            serde_json::json!([0.1f64, 0.2, 0.3, 0.4]),
        );
        let sys = extract_system_columns(&map);
        assert_eq!(sys.len(), 1);
        match sys.get("$vector").expect("vector") {
            CompactValue::Vector(v) => assert_eq!(v.len(), 4),
            other => panic!("expected Vector, got {:?}", other),
        }
    }
}


/// 行序列化字节快照（差距 #11：编解码面长尾回归）。
///
/// 与 `format/encode_snapshot_tests.rs` 同口径：只快照**纯函数**输出字节。
/// 行布局是「V2 bitmap / 自描述 / 系统段」三种形态的叠加——字段宽度、bitmap
/// 位序或系统段标记一位之差，即可让已落盘数据读不出（成对改编解码时功能
/// 测试仍绿）。快照把整条字节序列固化，任何漂移显形于 diff。
#[cfg(test)]
mod row_codec_snapshot_tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// V2 格式（`schema_available=true`）：`FORMAT_V2(1) + key(8, LE) + bitmap(8, LE) + values`。
    #[test]
    fn snapshot_serialize_row_v2() {
        let row = Row {
            key: 42,
            field_names: Arc::new(vec!["a".to_string(), "b".to_string()]),
            values: smallvec::smallvec![CompactValue::I64(1), CompactValue::String("x".to_string())],
            system_values: HashMap::new(),
        };
        let bytes = serialize_row_safe(&row, true);
        insta::assert_snapshot!("serialize_row_v2", hex(&bytes));
    }

    /// 自描述格式（`schema_available=false` → FORMAT_BINCODE，字段名内嵌于字节流）。
    /// 该形态是 rollback/重启后免外部 schema 恢复字段名的关键路径。
    #[test]
    fn snapshot_serialize_row_self_describing() {
        let row = Row {
            key: 7,
            field_names: Arc::new(vec!["a".to_string()]),
            values: smallvec::smallvec![CompactValue::I64(9)],
            system_values: HashMap::new(),
        };
        let bytes = serialize_row_safe(&row, false);
        insta::assert_snapshot!("serialize_row_self_describing", hex(&bytes));
    }

    /// 带系统列（`$vector`）：主负载之后追加系统段——段标记与端锚定位置必须稳定。
    #[test]
    fn snapshot_serialize_row_with_system_section() {
        let mut sys = HashMap::new();
        sys.insert(
            "$vector".to_string(),
            CompactValue::Vector(vec![0.5f32, -1.0, 2.5, 3.25].into_boxed_slice()),
        );
        let row = Row {
            key: 42,
            field_names: Arc::new(vec!["a".to_string()]),
            values: smallvec::smallvec![CompactValue::I64(1)],
            system_values: sys,
        };
        let bytes = serialize_row_safe(&row, true);
        insta::assert_snapshot!("serialize_row_with_system_section", hex(&bytes));
    }
}
