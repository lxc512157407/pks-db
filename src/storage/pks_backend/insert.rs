use crate::error::PksResult;
use crate::storage::value_compress;
use serde_json::Value;
use std::collections::HashMap;

use super::types::CompactValue;

impl super::open::PksBackend {
    /// 全二进制写入（核心接口）
    pub fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 真正的二进制写入：直接编码 CompactValue，跳过 JSON 转换
        let mut buf = Vec::with_capacity(values.len() * 16);
        for val in values {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// 批量全二进制写入（核心接口）
    pub fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        for (key, values) in rows {
            self.insert_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// JSON 兼容插入 — 默认转换为二进制写入
    pub fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| values.keys().cloned().collect());
        let compact_values = super::utils::values_to_compact(&values, &field_names);
        self.insert_binary(table, key, &compact_values)
    }

    /// 批量 JSON 写入 — 默认转换为批量二进制写入
    pub fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| rows[0].1.keys().cloned().collect());

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = super::utils::values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();

        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();

        self.insert_many_binary(table, &ptr_rows)
    }
}
