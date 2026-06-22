//! Region 辅助函数：指针编解码、路径计算、region 发现

use super::types::OFFSET_MASK;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 将 (region_id, offset) 打包为单个 u64
#[inline]
pub fn pack_record_ptr(region_id: u16, offset: u64) -> u64 {
    ((region_id as u64) << 48) | (offset & OFFSET_MASK)
}

/// 从 u64 解包出 (region_id, offset)
#[inline]
pub fn unpack_record_ptr(record_ptr: u64) -> (u16, u64) {
    ((record_ptr >> 48) as u16, record_ptr & OFFSET_MASK)
}

/// 根据 base_path 和 region_id 构造 region 文件路径
pub fn region_path(base_path: &Path, region_id: u16) -> PathBuf {
    if region_id == 0 {
        return base_path.to_path_buf();
    }
    let file_name = base_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pksdb");
    base_path.with_file_name(format!("{}.r{:06}.journal", file_name, region_id))
}

/// 扫描目录发现所有 region ID
pub fn discover_region_ids(base_path: &Path) -> std::io::Result<Vec<u16>> {
    let mut ids = Vec::new();
    if base_path.exists() {
        ids.push(0);
    }

    let Some(parent) = base_path.parent() else {
        return Ok(ids);
    };
    let Some(file_name) = base_path.file_name().and_then(|name| name.to_str()) else {
        return Ok(ids);
    };

    let prefix = format!("{}.r", file_name);
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) || !name.ends_with(".journal") {
            continue;
        }
        let region_part = &name[prefix.len()..name.len() - ".journal".len()];
        if let Ok(region_id) = region_part.parse::<u16>() {
            ids.push(region_id);
        }
    }

    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// 从 value 字节解析为 serde_json::Value，正确处理格式字节（铁律 22 公共函数）。
///
/// value 布局：`[format_byte][可能 8 字节 key][payload]`
/// - `FORMAT_BINCODE` (0x01)：跳过格式字节和 key（共 9 字节），用自描述解码后转为 JSON
/// - `FORMAT_V2` (0x02)：需要表 schema（字段名列表）才能解码，此处无法获取，返回 None
/// - 其他：回退 JSON 解析（适用于遗留 JSON 格式或原始数据）
///
/// 修复 A-20/A-21/A-47 冰山问题：原 `build_sorted_indexes` / `update_region_meta`
/// 仅尝试 JSON 解析，导致 BINCODE 格式（生产数据主要格式）的 ZoneMap / SortedIndex
/// 条目永远为空，查询优化器依赖 ZoneMap 做区域裁剪完全失效。
pub(crate) fn parse_value_to_json(value: &[u8]) -> Option<serde_json::Value> {
    use crate::storage::bitcask::format::{FORMAT_BINCODE, FORMAT_V2};
    if value.len() > 9 && value[0] == FORMAT_BINCODE {
        // 自描述格式：跳过格式字节和 key，使用内嵌字段名解码（参考 A91 修复）
        let empty_fn = std::sync::Arc::new(Vec::new());
        let row = crate::storage::bitcask_backend::serialize::decode_self_describing_payload(
            0,
            &value[9..],
            &empty_fn,
        )?;
        let mut map = serde_json::Map::new();
        for (field, val) in row.iter() {
            map.insert(field.to_string(), val.to_json_value());
        }
        Some(serde_json::Value::Object(map))
    } else if value.len() > 9 && value[0] == FORMAT_V2 {
        // V2 格式需要表 schema（字段名列表）才能解码，此处无法获取
        // TODO: 恢复时若能获取表名映射，可补充 V2 zone map 构建
        None
    } else {
        // 回退：尝试 JSON 解析（适用于遗留 JSON 格式或原始数据）
        serde_json::from_slice::<serde_json::Value>(value).ok()
    }
}

/// 封印时构建排序索引和字段 Zone Map
/// 纯计算函数，不获取任何锁
pub fn build_sorted_indexes(
    region_id: u16,
    journal: &crate::storage::bitcask::journal::Journal,
) -> (
    HashMap<String, super::types::SortedFieldIndex>,
    super::types::FieldZoneMap,
) {
    use super::super::format::{self, Record};
    use super::types::{FieldZoneMap, SortedFieldIndex};

    let mut field_values: HashMap<String, Vec<(f64, u64)>> = HashMap::new();
    let mut field_zone = FieldZoneMap::default();

    if let Ok(records) = journal.recovery_scan() {
        for (payload, offset) in records {
            let record_ptr = pack_record_ptr(region_id, offset);
            if let Ok(Record::Insert { value, .. }) = format::decode_record(&payload) {
                if let Some(row) = parse_value_to_json(value) {
                    if let Some(obj) = row.as_object() {
                        for (field, val) in obj {
                            field_zone.update_from_value(field, val);
                            if let Some(n) = val.as_f64() {
                                field_values
                                    .entry(field.clone())
                                    .or_default()
                                    .push((n, record_ptr));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut sorted_indexes = HashMap::new();
    for (field, mut entries) in field_values {
        entries.sort_unstable_by(|a, b| match (a.0.is_nan(), b.0.is_nan()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal),
        });
        let mut idx = SortedFieldIndex::default();
        idx.entries = entries;
        idx.train_learned_index(); // DobLIX PLA + LIPP 自动训练
        sorted_indexes.insert(field, idx);
    }

    (sorted_indexes, field_zone)
}
