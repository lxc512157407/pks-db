/// PKS-DB 更新模块
///
/// 二进制优先更新实现：
/// - update_binary：全二进制更新
/// - update：JSON 兼容更新
/// - update_atomic：原子更新（事务中使用）
use crate::error::PksResult;
use crate::storage::value_compress;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::types::{CompactValue, Row};

impl super::open::PksBackend {
    /// 全二进制更新（核心接口）
    pub fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        // 直接写入更新后的二进制数据
        let mut buf = Vec::with_capacity(updates.len() * 16);
        for val in updates {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// JSON 兼容更新 — 默认转换为二进制更新
    pub fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);

        // 获取现有行或创建新行
        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed)?
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        // 更新字段
        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        // 二进制编码写入
        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// 原子更新（事务中使用）
    pub fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);

        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed).unwrap_or_else(|_| Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    super::utils::apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        // 使用二进制编码写入
        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }
}
