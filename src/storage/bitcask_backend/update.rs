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

        // [DIAG] 立即验证 engine.get 是否返回刚写入的 data
        let verify = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        match &verify {
            Some(v) if v == &data => {
                eprintln!("DIAG_VERIFY: OK — get after insert matches written data");
            }
            Some(v) => {
                eprintln!(
                    "DIAG_VERIFY: MISMATCH — written {} bytes, got {} bytes. \
                     written_tail={:02x?} got_tail={:02x?}",
                    data.len(),
                    v.len(),
                    &data[data.len().saturating_sub(6)..],
                    &v[v.len().saturating_sub(6)..],
                );
            }
            None => {
                eprintln!("DIAG_VERIFY: GET RETURNED NONE after insert!");
            }
        }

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
        // [DIAG] 打印字节差异
        if let Some(ref old) = old_bytes {
            eprintln!(
                "DIAG_UPDATE: table={} key={} old_len={} new_len={} \
                 old_hdr={:02x?} new_hdr={:02x?} \
                 old_tail={:02x?} new_tail={:02x?}",
                table,
                key,
                old.len(),
                data.len(),
                &old[..old.len().min(17)],
                &data[..data.len().min(17)],
                &old[old.len().saturating_sub(10)..],
                &data[data.len().saturating_sub(10)..],
            );
        }

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // [DIAG] 验证 update 路径的 engine.get 一致性
        let verify_up = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        match &verify_up {
            Some(v) if v == &data => {
                eprintln!("DIAG_VERIFY_UPDATE: OK len={}", v.len());
            }
            Some(v) => {
                eprintln!(
                    "DIAG_VERIFY_UPDATE: MISMATCH written={} got={}",
                    data.len(),
                    v.len()
                );
            }
            None => {
                eprintln!("DIAG_VERIFY_UPDATE: NONE");
            }
        }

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
