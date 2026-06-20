//! Bitcask 后端字段索引辅助方法。
//!
//! 从 insert.rs 拆分而来，集中实现字段索引的更新与查询逻辑，
//! 供插入路径（update_index / update_index_batch）和扫描路径（index_lookup）复用。
use crate::storage::bitcask_backend::open::BitcaskBackend;
use serde_json::Value;
use std::collections::HashMap;

impl BitcaskBackend {
    /// 更新单条记录的字段索引（仅对 EntityDef 中标记 indexed 的字段生效）。
    pub(crate) fn update_index(&self, table: &str, key: i64, values: &HashMap<String, Value>) {
        let indexed_fields: Vec<String> = if let Some(entity) = crate::entity::get_entity(table) {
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
        let indexed_fields: Vec<String> = if let Some(entity) = crate::entity::get_entity(table) {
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

    /// 使用字段索引查找匹配过滤条件的键集合。
    ///
    /// 返回 None 表示无可用的字段索引（调用方应回退到全表扫描）；
    /// 返回 Some(vec) 表示索引命中后的候选键列表。
    pub(crate) fn index_lookup(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<i64>> {
        let indexes = self.indexes.read().ok()?;
        let idx = indexes.get(table)?;

        let mut result_bitmap: Option<crate::storage::field_index::Bitmap> = None;
        let mut used_index = false;

        for (field, val) in filters {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                continue;
            }

            if idx.indexed_fields().is_empty() || !idx.indexed_fields().contains(&field.as_str()) {
                continue;
            }

            let val_str = json_value_to_index_string(val);

            if let Some(bm) = idx.get_eq(field, &val_str) {
                used_index = true;
                result_bitmap = Some(match result_bitmap {
                    Some(existing) => existing.and(bm),
                    None => bm.clone(),
                });
            } else {
                used_index = true;
                result_bitmap = Some(crate::storage::field_index::Bitmap::new());
            }
        }

        if !used_index {
            return None;
        }

        let bm = result_bitmap?;
        Some(bm.iter_set().map(|pos| pos as i64).collect())
    }
}

/// 将 JSON 值归一化为索引字符串表示。
///
/// 提取自此文件的 update_index / update_index_batch / index_lookup 三处重复逻辑（铁律 22）。
fn json_value_to_index_string(val: &Value) -> String {
    match val {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        _ => serde_json::to_string(val).unwrap_or_default(),
    }
}
