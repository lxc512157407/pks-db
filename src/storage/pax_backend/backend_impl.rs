/// StorageBackend trait 实现
///
/// 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
/// 以满足单文件不超过 300 行的架构约束。

use super::*;
use crate::entity::EntityDef;
use crate::storage::pax_wal::PaxWalOp;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend, Transaction};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl StorageBackend for PaxBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        if path.exists() {
            let mut tables = self.tables.write().unwrap();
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

        self.wal.wal_replay(|table, key, op| {
            let mut tables = self.tables.write().unwrap();
            if let Some(t) = tables.get_mut(table) {
                match op {
                    PaxWalOp::Insert(values) => { t.insert_row(key, values.clone()); }
                    PaxWalOp::Update(updates) => { let _ = t.update_row(key, updates); }
                    PaxWalOp::Delete => { t.delete_row(key); }
                }
            }
        }).map_err(|e| PksError::DatabaseError(format!("WAL 重放失败: {}", e)))?;

        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.wal.wal_append(table, key, PaxWalOp::Insert(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_compact_row(key, values);
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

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
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.wal.wal_append(table, key, PaxWalOp::Update(HashMap::new()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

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
        self.wal.wal_append(table, key, PaxWalOp::Update(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.update_row(key, &values);
        Ok(())
    }

    fn update_atomic(&self, table: &str, key: i64, atomic_data: &HashMap<String, Value>) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        t.flush_buffer();

        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    for (field_name, op_value) in atomic_data {
                        if let Some(&col_idx) = t.field_index.get(field_name) {
                            if col_idx < block.columns.len() && offset < block.columns[col_idx].data.len() {
                                let current = &block.columns[col_idx].data[offset];
                                let new_cv = utils::apply_atomic_op(current, op_value);
                                block.columns[col_idx].data[offset] = new_cv;
                                block.columns[col_idx].null_bitmap[offset] = false;
                                block.columns[col_idx].zone_map = Some(utils::compute_zone_map(&block.columns[col_idx].data));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.wal.wal_append(table, key, PaxWalOp::Delete)
            .map_err(|e| PksError::DatabaseError(format!("WAL 写入失败: {}", e)))?;
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.delete_row(key);
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }

        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rows = t.scan_all();
        Ok(rows.into_iter().map(|row| {
            let key = row.key;
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            (key, buf)
        }).collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let all = t.scan_all();
        Ok(all.into_iter().filter(|r| r.key >= start && r.key <= end).collect())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rotated: usize = t.blocks.iter().map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count()).sum();
        Ok((rotated + t.buffer.len()) as u64)
    }

    fn flush(&self) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        for (_, t) in tables.iter_mut() {
            t.flush_buffer();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        Ok(Transaction {
            txn_id: txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
        })
    }

    fn commit(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }

    fn rollback(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
}
