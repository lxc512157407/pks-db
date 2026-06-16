/// Bitcask 后端更新操作模块
use crate::error::{PksError, PksResult};
use crate::protocol::parse_update_operation;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{deserialize_row, serialize_row};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{apply_update_operation_to_value, CompactValue, Row};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

impl BitcaskBackend {
    /// 保存到事务快照
    ///
    /// A75: 当 `txn_id` 为 `Some(id)` 时只保存到指定事务；
    /// 为 `None` 时保存到所有活跃事务（向后兼容）。
    pub(crate) fn save_to_snapshot(
        &self,
        table: &str,
        key: i64,
        old_bytes: &[u8],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let snapshot_key = format!("{}\x00{}", table, key);

        // A75: 如果指定了 txn_id，只保存到该事务
        if let Some(id) = txn_id {
            let mut txns = self
                .transactions
                .write()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            if let Some(txn) = txns.get_mut(id) {
                if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                    && !txn.snapshot.contains_key(&snapshot_key)
                {
                    txn.snapshot.insert(snapshot_key, old_bytes.to_vec());
                }
            }
            return Ok(());
        }

        // 无 txn_id 时：检查是否有活跃事务（快速路径）
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == crate::storage::pks_backend::TransactionStatus::Active
                    && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// A76: 为事务保存插入记录快照（rollback 时删除该行）
    ///
    /// snapshot_key 格式 `insert:{table}\x00{key}`，old_bytes 为空。
    pub(crate) fn save_insert_to_snapshot(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let snapshot_key = format!("insert:{}\x00{}", table, key);

        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            if let Some(id) = txn_id {
                txns.get(id).is_some_and(|txn| {
                    txn.status == crate::storage::pks_backend::TransactionStatus::Active
                        && !txn.snapshot.contains_key(&snapshot_key)
                })
            } else {
                txns.iter().any(|(_, txn)| {
                    txn.status == crate::storage::pks_backend::TransactionStatus::Active
                        && !txn.snapshot.contains_key(&snapshot_key)
                })
            }
        };

        if !has_active {
            return Ok(());
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        if let Some(id) = txn_id {
            if let Some(txn) = txns.get_mut(id) {
                if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                    && !txn.snapshot.contains_key(&snapshot_key)
                {
                    txn.snapshot.insert(snapshot_key, Vec::new());
                }
            }
        } else {
            for (_, txn) in txns.iter_mut() {
                if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                    && !txn.snapshot.contains_key(&snapshot_key)
                {
                    txn.snapshot.insert(snapshot_key.clone(), Vec::new());
                }
            }
        }
        Ok(())
    }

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
            deserialize_row(&plain, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let plain = serialize_row(&row, table);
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

        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        let field_names = get_field_names(table);
        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            }
        };

        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                row.set(&field_names[i], val.clone());
            }
        }

        row.key = key;
        let plain = serialize_row(&row, table);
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
            deserialize_row(&plain, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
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
        let plain = serialize_row(&row, table);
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
