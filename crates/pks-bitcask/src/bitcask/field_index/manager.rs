/// 多字段索引管理器
///
/// field_name → FieldPostingIndex 的映射管理。
/// 支持 insert_record / remove_record / remove_by_ptr / query_eq / query_and / query_or / query_not
/// 以及 clear / rebuild_from_records 等操作。
use std::collections::{HashMap, HashSet};

use super::normalize::normalize_field_value;
use super::posting::FieldPostingIndex;
use pks_common::binary_codec::{decode_value_from_bytes, skip_value};

/// 多字段索引管理器
///
/// field_name → FieldPostingIndex
#[derive(Debug, Clone, Default)]
pub struct FieldIndexManager {
    indexes: HashMap<String, FieldPostingIndex>,
    /// 哪些字段需要建索引
    indexed_fields: HashSet<String>,
    /// 反向索引：record_ptr → Vec<(field_name, normalized_value)>
    /// 用于 remove_by_ptr O(1) 直接定位，避免遍历所有 posting list (M-08)
    reverse_index: HashMap<u64, Vec<(String, String)>>,
}

impl FieldIndexManager {
    /// 创建新的字段索引管理器
    pub fn new(indexed_fields: &[String]) -> Self {
        Self {
            indexes: HashMap::new(),
            indexed_fields: indexed_fields.iter().cloned().collect(),
            reverse_index: HashMap::new(),
        }
    }
}

impl FieldIndexManager {
    /// 插入一条记录到所有 indexed 字段索引
    ///
    /// bincode 路径：流式扫描，只反序列化 indexed 字段，跳过非索引字段的值字节
    /// JSON 路径：直接查找 indexed 字段而非遍历全部
    pub fn insert_record(&mut self, value_json: &[u8], record_ptr: u64) {
        if value_json.is_empty() || self.indexed_fields.is_empty() {
            return;
        }

        // H24: 使用 FORMAT_BINCODE 常量替代硬编码 1，消除 magic byte 歧义
        if value_json[0] == super::super::format::FORMAT_BINCODE {
            self.insert_record_bincode(value_json, record_ptr);
        } else {
            self.insert_record_json(value_json, record_ptr);
        }
    }

    /// 自描述（FORMAT_BINCODE）格式：流式扫描，跳过非索引字段
    ///
    /// 磁盘格式与 `bitcask_backend::serialize::types::encode_self_describing_payload`
    /// 及 `binary_codec` 的 CompactValue 编解码保持一致（铁律 9，统一格式）：
    ///   `[FORMAT_BINCODE 1B][key 8B LE][num_fields 4B LE]([name_len 2B LE][name][CompactValue])*`
    ///
    /// 历史 bug（#DEP-4）：此前用 bincode v1 wire format 游标解码（vec_len/name_len
    /// 取 u64、value 取 u32 variant tag），与真实写入格式完全不匹配，导致 schema 缺失
    /// 场景的自描述行字段索引静默失效。现直接复用 binary_codec 的解码原语。
    fn insert_record_bincode(&mut self, value_json: &[u8], record_ptr: u64) {
        let data = &value_json[1..];
        // 跳过 key (i64, 8 bytes)
        if data.len() < 8 {
            return;
        }
        let mut pos = 8usize;
        // num_fields: u32 LE
        let Some(num_fields) = read_u32_le(data, &mut pos) else {
            return;
        };
        for _ in 0..num_fields {
            // name_len: u16 LE + name utf8 bytes
            let Some(name_len) = read_u16_le(data, &mut pos) else {
                return;
            };
            if pos + name_len > data.len() {
                return;
            }
            let Ok(field_name) = std::str::from_utf8(&data[pos..pos + name_len]) else {
                return;
            };
            let field_name = field_name.to_string();
            pos += name_len;

            if self.indexed_fields.contains(&field_name) {
                let Some((cv, consumed)) = decode_value_from_bytes(&data[pos..]) else {
                    return;
                };
                pos += consumed;
                // 与 JSON 路径一致：经 normalize_field_value 规范化，确保两种磁盘格式
                // 对同一逻辑记录产生完全相同的索引项（索引内容不应依赖 wire format）。
                let normalized = normalize_field_value(&cv.to_json_value());
                let index = self.indexes.entry(field_name.clone()).or_default();
                index.insert(&normalized, record_ptr);
                self.reverse_index
                    .entry(record_ptr)
                    .or_default()
                    .push((field_name, normalized));
            } else {
                let Some(consumed) = skip_value(&data[pos..]) else {
                    return;
                };
                pos += consumed;
            }
        }
    }

    /// JSON 格式：直接查找 indexed 字段
    ///
    /// H91 注释（2026-06-17 交叉验证）：虽然 serde_json::from_slice 会反序列化整个
    /// Value，但第 97 行 `for field_name in &self.indexed_fields` 仅遍历索引字段的
    /// key（HashMap O(1) 查找），不会遍历全部 JSON 字段。
    fn insert_record_json(&mut self, value_json: &[u8], record_ptr: u64) {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(value_json) else {
            return;
        };
        let Some(obj) = value.as_object() else {
            return;
        };
        for field_name in &self.indexed_fields {
            if let Some(field_val) = obj.get(field_name.as_str()) {
                let normalized = normalize_field_value(field_val);
                let index = self.indexes.entry(field_name.clone()).or_default();
                index.insert(&normalized, record_ptr);
                self.reverse_index
                    .entry(record_ptr)
                    .or_default()
                    .push((field_name.clone(), normalized));
            }
        }
    }

    /// 从所有字段索引中移除一条记录
    pub fn remove_record(&mut self, value_json: &[u8], record_ptr: u64) {
        if value_json.is_empty() || self.indexed_fields.is_empty() {
            return;
        }
        // H24: 使用 FORMAT_BINCODE 常量替代硬编码 1，消除 magic byte 歧义
        if value_json[0] == super::super::format::FORMAT_BINCODE {
            self.remove_by_ptr(record_ptr);
            return;
        }

        let Ok(value) = serde_json::from_slice::<serde_json::Value>(value_json) else {
            return;
        };
        let Some(obj) = value.as_object() else {
            return;
        };

        for (field_name, field_val) in obj {
            if !self.indexed_fields.contains(field_name) {
                continue;
            }
            let normalized = normalize_field_value(field_val);
            if let Some(index) = self.indexes.get_mut(field_name) {
                index.remove(&normalized, record_ptr);
            }
        }
        self.reverse_index.remove(&record_ptr);
    }

    /// 从所有字段索引中移除一条记录（仅知道 key，不知道 value 时）
    /// 通过反向索引 O(1) 直接定位，无需遍历所有 posting list (M-08)
    pub fn remove_by_ptr(&mut self, record_ptr: u64) {
        if let Some(fields) = self.reverse_index.remove(&record_ptr) {
            for (field_name, field_value) in fields {
                if let Some(index) = self.indexes.get_mut(&field_name) {
                    index.remove(&field_value, record_ptr);
                }
            }
        }
    }

    /// 单字段等值查询
    pub fn query_eq(&self, field: &str, value: &serde_json::Value) -> HashSet<u64> {
        let normalized = normalize_field_value(value);
        self.indexes
            .get(field)
            .map(|idx| idx.query_eq(&normalized))
            .unwrap_or_default()
    }

    /// 多字段 AND 查询：所有条件同时满足
    pub fn query_and(&self, conditions: &[(&str, &serde_json::Value)]) -> HashSet<u64> {
        if conditions.is_empty() {
            return HashSet::new();
        }

        let mut result = self.query_eq(conditions[0].0, conditions[0].1);
        for (field, value) in &conditions[1..] {
            let matched = self.query_eq(field, value);
            result = result.intersection(&matched).cloned().collect();
            if result.is_empty() {
                return result;
            }
        }
        result
    }

    /// 多字段 OR 查询：任意条件满足
    pub fn query_or(&self, conditions: &[(&str, &serde_json::Value)]) -> HashSet<u64> {
        let mut result = HashSet::new();
        for (field, value) in conditions {
            let matched = self.query_eq(field, value);
            result.extend(matched);
        }
        result
    }

    /// NOT 查询：返回不在指定条件中的所有 record_ptr
    pub fn query_not(
        &self,
        field: &str,
        value: &serde_json::Value,
        all_ptrs: &HashSet<u64>,
    ) -> HashSet<u64> {
        let matched = self.query_eq(field, value);
        all_ptrs.difference(&matched).cloned().collect()
    }

    /// 清空所有索引
    pub fn clear(&mut self) {
        for index in self.indexes.values_mut() {
            index.clear();
        }
        self.reverse_index.clear();
    }

    /// 获取指定字段的索引（如果存在）
    pub fn get_field_index(&self, field: &str) -> Option<&FieldPostingIndex> {
        self.indexes.get(field)
    }

    /// 是否有指定字段的索引
    pub fn has_field_index(&self, field: &str) -> bool {
        self.indexed_fields.contains(field) && self.indexes.contains_key(field)
    }

    /// 获取所有已索引的字段名
    pub fn indexed_fields(&self) -> Vec<String> {
        self.indexed_fields.iter().cloned().collect()
    }

    /// 从记录列表重建所有索引
    pub fn rebuild_from_records(&mut self, records: &[(Vec<u8>, u64)]) {
        self.clear();
        for (payload, record_ptr) in records {
            self.insert_record(payload, *record_ptr);
        }
    }
}

/// 读取 u32 LE 并推进 pos，越界返回 None。
#[inline]
fn read_u32_le(data: &[u8], pos: &mut usize) -> Option<usize> {
    if *pos + 4 > data.len() {
        return None;
    }
    let v = u32::from_le_bytes(
        data[*pos..*pos + 4]
            .try_into()
            .ok()?,
    );
    *pos += 4;
    Some(v as usize)
}

/// 读取 u16 LE 并推进 pos，越界返回 None。
#[inline]
fn read_u16_le(data: &[u8], pos: &mut usize) -> Option<usize> {
    if *pos + 2 > data.len() {
        return None;
    }
    let v = u16::from_le_bytes(
        data[*pos..*pos + 2]
            .try_into()
            .ok()?,
    );
    *pos += 2;
    Some(v as usize)
}
