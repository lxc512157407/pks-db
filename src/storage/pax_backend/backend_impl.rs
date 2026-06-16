//! StorageBackend trait 实现
//!
//! 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
//! 以满足单文件不超过 300 行的架构约束。

use super::*;
use crate::entity::EntityDef;
use crate::storage::pax_wal::PaxWalOp;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend, Transaction};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// 安全获取写锁，锁中毒时返回错误
#[inline]
fn write_tables(
    tables: &std::sync::RwLock<HashMap<String, PaxTable>>,
) -> PksResult<std::sync::RwLockWriteGuard<'_, HashMap<String, PaxTable>>> {
    tables
        .write()
        .map_err(|e| PksError::InvalidOperation(format!("write lock poisoned: {}", e)))
}

/// 安全获取读锁，锁中毒时返回错误
#[inline]
fn read_tables(
    tables: &std::sync::RwLock<HashMap<String, PaxTable>>,
) -> PksResult<std::sync::RwLockReadGuard<'_, HashMap<String, PaxTable>>> {
    tables
        .read()
        .map_err(|e| PksError::InvalidOperation(format!("read lock poisoned: {}", e)))
}

/// 获取指定表的读引用，表不存在时返回错误
fn get_table_read<'a>(
    tables: &'a HashMap<String, PaxTable>,
    table: &str,
) -> PksResult<&'a PaxTable> {
    tables
        .get(table)
        .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))
}

/// 获取指定表的写引用，表不存在时返回错误
fn get_table_write<'a>(
    tables: &'a mut HashMap<String, PaxTable>,
    table: &str,
) -> PksResult<&'a mut PaxTable> {
    tables
        .get_mut(table)
        .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))
}

/// 将 Row 转换为回滚快照二进制
fn row_snapshot_bytes(row: &Row, table: &str) -> Vec<u8> {
    crate::storage::bitcask_backend::serialize::serialize_row(row, table)
}

impl PaxBackend {
    fn save_txn_snapshot(
        &self,
        txn_id: Option<&str>,
        table: &str,
        key: i64,
        old_row: Option<Row>,
    ) -> PksResult<()> {
        let Some(txn_id) = txn_id else {
            return Ok(());
        };
        let mut txns = self
            .transactions
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("txn lock: {}", e)))?;
        let Some(txn) = txns.get_mut(txn_id) else {
            return Ok(());
        };
        let snapshot_key = format!("{}:{}", table, key);
        txn.snapshot.entry(snapshot_key).or_insert_with(|| {
            old_row
                .map(|r| row_snapshot_bytes(&r, table))
                .unwrap_or_default()
        });
        Ok(())
    }
}

impl StorageBackend for PaxBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        if path.exists() {
            let mut tables = write_tables(&self.tables)?;
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("pax") {
                        if let Some(table_name) = p.file_stem().and_then(|s| s.to_str()) {
                            if let Some(entity) = crate::entity::get_entity(table_name) {
                                if let Ok(table) = utils::load_table_from_file(&p, &entity) {
                                    tables.insert(table_name.to_string(), table);
                                }
                            }
                        }
                    }
                }
            }
        }

        let tables_ref = &self.tables;
        self.wal
            .wal_replay(|table, key, op| {
                // wal_replay 闭包签名为 Fn() -> ()，无法返回 Result，
                // 此处用 unwrap_or_default 回退（锁中毒时跳过该条 WAL 记录）
                let Ok(mut tables) = write_tables(tables_ref) else {
                    return;
                };
                if let Some(t) = tables.get_mut(table) {
                    match op {
                        PaxWalOp::Insert(values) => {
                            t.insert_row(key, values.clone());
                        }
                        PaxWalOp::Update(updates) => {
                            let _ = t.update_row(key, updates);
                        }
                        PaxWalOp::Delete => {
                            t.delete_row(key);
                        }
                    }
                }
            })
            .map_err(|e| PksError::DatabaseError(format!("WAL 重放失败: {}", e)))?;

        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = write_tables(&self.tables)?;
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    fn insert_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal
            .wal_append(table, key, PaxWalOp::Insert(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = write_tables(&self.tables)?;
        get_table_write(&mut tables, table)?.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        // 批量写入 WAL，确保崩溃恢复
        for (key, values) in rows {
            self.wal
                .wal_append(table, *key, PaxWalOp::Insert(values.clone()))
                .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        }
        let mut tables = write_tables(&self.tables)?;
        let t = get_table_write(&mut tables, table)?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        // 二进制插入也需要 WAL 记录，否则崩溃丢数据
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut map = HashMap::new();
        for (i, val) in values.iter().enumerate() {
            if i < field_names.len() {
                map.insert(field_names[i].clone(), val.to_json_value());
            }
        }
        self.wal
            .wal_append(table, key, PaxWalOp::Insert(map))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = write_tables(&self.tables)?;
        get_table_write(&mut tables, table)?.insert_compact_row(key, values);
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;

        if let Some(row) = t.get(key) {
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            Ok(Some(Arc::new(buf)))
        } else {
            Ok(None)
        }
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.wal
            .wal_append(table, key, PaxWalOp::Update(HashMap::new()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = write_tables(&self.tables)?;
        let t = get_table_write(&mut tables, table)?;

        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();

        let mut values = HashMap::new();
        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                values.insert(field_names[i].clone(), val.to_json_value());
            }
        }

        t.update_row(key, &values);
        Ok(())
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.update_with_txn(table, key, values, None)
    }

    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal
            .wal_append(table, key, PaxWalOp::Update(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = write_tables(&self.tables)?;
        get_table_write(&mut tables, table)?.update_row(key, &values);
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn(table, key, atomic_data, None)
    }

    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        let mut tables = write_tables(&self.tables)?;
        let t = get_table_write(&mut tables, table)?;

        t.flush_buffer();

        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    for (field_name, op_value) in atomic_data {
                        if let Some(&col_idx) = t.field_index.get(field_name) {
                            if col_idx < block.columns.len()
                                && offset < block.columns[col_idx].data.len()
                            {
                                let current = &block.columns[col_idx].data[offset];
                                let new_cv = utils::apply_atomic_op(current, op_value);
                                block.columns[col_idx].data[offset] = new_cv;
                                block.columns[col_idx].null_bitmap[offset] = false;
                                block.columns[col_idx].zone_map =
                                    Some(utils::compute_zone_map(&block.columns[col_idx].data));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal
            .wal_append(table, key, PaxWalOp::Delete)
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = write_tables(&self.tables)?;
        get_table_write(&mut tables, table)?.delete_row(key);
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;

        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }

        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        // 利用 key_index 做范围查找，避免全表扫描
        let matched_keys: Vec<i64> = t
            .key_index
            .keys()
            .filter(|&&k| k >= start && k <= end)
            .copied()
            .collect();
        let mut rows = Vec::with_capacity(matched_keys.len());
        for key in matched_keys {
            if let Some(row) = t.get(key) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        let rotated: usize = t
            .blocks
            .iter()
            .map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count())
            .sum();
        Ok((rotated + t.buffer.len()) as u64)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        let tables = read_tables(&self.tables)?;
        Ok(tables.keys().cloned().collect())
    }

    fn flush(&self) -> PksResult<()> {
        let mut tables = write_tables(&self.tables)?;
        for (_, t) in tables.iter_mut() {
            t.flush_buffer();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
        };
        self.transactions
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("txn lock: {}", e)))?
            .insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.transactions
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("txn lock: {}", e)))?
            .remove(txn_id);
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let txn = self
            .transactions
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("txn lock: {}", e)))?
            .remove(txn_id);
        if let Some(txn) = txn {
            for (snapshot_key, bytes) in txn.snapshot {
                let Some((table, key_str)) = snapshot_key.split_once(':') else {
                    continue;
                };
                let Ok(key) = key_str.parse::<i64>() else {
                    continue;
                };
                if bytes.is_empty() {
                    self.delete_binary(table, key)?;
                } else if let Some(row) =
                    crate::storage::bitcask_backend::serialize::deserialize_row(&bytes, table)
                {
                    let values: Vec<CompactValue> = row.values.into_vec();
                    self.insert_binary(table, key, &values)?;
                }
            }
        }
        Ok(())
    }
}
