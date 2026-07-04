/// Bitcask 后端更新操作模块
use crate::error::{PksError, PksResult};
use crate::protocol::parse_update_operation;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_with_graph;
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
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 会按 field 索引写入 values 导致越界 panic。
            let names = get_field_names(table, &self.entity_graph_arc());
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let plain = self.serialize_row_for_table(&row, table);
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

        // Bug修复（I1 分片锁版）：per-key 锁保证 Read-Modify-Write 原子性。
        // 没有这把锁，并发 $inc 会丢失更新（get→modify→insert 之间被其他线程覆盖）。
        // 锁键用 "table\0key" 格式，避免 table 名含分隔符导致碰撞；
        // 通过 hash_key 映射到固定 2^16 分片之一（固定内存，不随 key 基数增长）。
        // parking_lot::Mutex::lock 直接返回 guard（不中毒，无 Result），消除 S8 风险。
        let lock_key = format!("{}\0{}", table, key);
        let shard = (crate::storage::bitcask::index::hash_key(lock_key.as_bytes()) as usize)
            % super::open::KEY_LOCK_SHARDS;
        let _guard = self.key_locks[shard].lock();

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
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set/Row::get_mut 按索引访问 values 会越界 panic。
            let names = get_field_names(table, &self.entity_graph_arc());
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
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
        let plain = self.serialize_row_for_table(&row, table);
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
