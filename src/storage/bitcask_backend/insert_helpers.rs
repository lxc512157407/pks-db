//! Bitcask 后端字段索引辅助方法。
//!
//! 从 insert.rs 拆分而来，集中实现字段索引更新逻辑，供插入路径复用。
use crate::storage::bitcask_backend::open::BitcaskBackend;
use serde_json::Value;
use std::collections::HashMap;

impl BitcaskBackend {
    /// 更新单条记录的字段索引（仅对 EntityDef 中标记 indexed 的字段生效）。
    pub(crate) fn update_index(&self, table: &str, key: i64, values: &HashMap<String, Value>) {
        let indexed_fields: Vec<String> = if let Some(entity) = self.entity_graph_arc().get(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| crate::storage::field_index::FieldIndex::new(0));

        for field_name in &indexed_fields {
            if let Some(val) = values.get(field_name) {
                let val_str = json_value_to_index_string(val);
                idx.add_record(field_name, &val_str, key as u32);
            }
        }
    }

    /// 批量更新多条记录的字段索引（与 update_index 语义一致，减少锁获取次数）。
    pub(crate) fn update_index_batch(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) {
        let indexed_fields: Vec<String> = if let Some(entity) = self.entity_graph_arc().get(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| crate::storage::field_index::FieldIndex::new(0));

        for (key, values) in rows {
            for field_name in &indexed_fields {
                if let Some(val) = values.get(field_name) {
                    let val_str = json_value_to_index_string(val);
                    idx.add_record(field_name, &val_str, *key as u32);
                }
            }
        }
    }
}

/// 将 JSON 值归一化为索引字符串表示。
///
/// 提取自 update_index / update_index_batch 的重复逻辑（铁律 22）。
fn json_value_to_index_string(val: &Value) -> String {
    match val {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        _ => serde_json::to_string(val).unwrap_or_default(),
    }
}
