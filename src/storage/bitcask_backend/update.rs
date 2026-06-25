/// Bitcask 后端更新操作模块
use crate::error::{PksError, PksResult};
use crate::protocol::parse_update_operation;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    deserialize_row_with_graph, serialize_row, serialize_row_safe,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row, apply_update_operation_to_value};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

impl BitcaskBackend {
    /// 更新记录
    pub(crate) fn update_impl(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_with_txn_impl(table, key, values, None)
    }

    /// 更新记录并将快照归属到指定事务
    pub(crate) fn update_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            let plain = self.open_value_bytes(&bytes)?;
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: get_field_names(table, &self.entity_graph_arc()),
                    values: SmallVec::new(),
                },
            )
        } else {
            Row {
                key,
                field_names: get_field_names(table, &self.entity_graph_arc()),
                values: SmallVec::new(),
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        // 无注册 schema 时强制自描述格式（同 insert 路径，事务回滚 bug 修复）
        let schema_ok = !get_field_names(table, &self.entity_graph_arc()).is_empty();
        let plain = if schema_ok {
            serialize_row(&row, table)
        } else {
            serialize_row_safe(&row, false)
        };
        let data = self.seal_value_bytes(&plain)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    /// 二进制更新记录
    pub(crate) fn update_binary_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> PksResult<()> {
        self.update_binary_with_txn_impl(table, key, updates, None)
    }

    /// 二进制更新记录并将快照归属到指定事务
    pub(crate) fn update_binary_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let (row, data) = self.assemble_binary_row(table, key, updates, &old_bytes)?;

        // 新旧值相同则跳过 WAL 空更新（Plan 3 S3.2：禁止无意义的 WAL 写入）
        if old_bytes.as_ref() == Some(&data) {
            self.noop_skip_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    /// 原子更新记录
    pub(crate) fn update_atomic_impl(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn_impl(table, key, atomic_data, None)
    }

    /// 原子更新记录并将快照归属到指定事务
    pub(crate) fn update_atomic_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            let plain = self.open_value_bytes(&bytes)?;
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: get_field_names(table, &self.entity_graph_arc()),
                    values: SmallVec::new(),
                },
            )
        } else {
            Row {
                key,
                field_names: get_field_names(table, &self.entity_graph_arc()),
                values: SmallVec::new(),
            }
        };

        for (k, v) in atomic_data {
            if let Some(op) = parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        row.key = key;
        // 无注册 schema 时强制自描述格式（同 insert 路径，事务回滚 bug 修复）
        let schema_ok = !get_field_names(table, &self.entity_graph_arc()).is_empty();
        let plain = if schema_ok {
            serialize_row(&row, table)
        } else {
            serialize_row_safe(&row, false)
        };
        let data = self.seal_value_bytes(&plain)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }
}
