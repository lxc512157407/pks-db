use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row;
use crate::storage::bitcask_backend::utils::{get_field_names, hashmap_to_row};
use crate::storage::pks_backend::{
    CompactValue, Row, StorageBackend, Transaction, TransactionStatus,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl StorageBackend for BitcaskBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 BitcaskBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        self.ensure_namespace(&entity.table_name)?;
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = get_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
        };
        BitcaskBackend::insert_row_impl(self, table, &row)
    }

    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = get_field_names(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(key, values)| {
                let row = Row {
                    key: *key,
                    field_names: field_names.clone(),
                    values: values.to_vec().into(),
                };
                (*key, row)
            })
            .collect();
        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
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
        self.ensure_namespace(table)?;
        let field_names = get_field_names(table);
        let row = hashmap_to_row(key, &values, &field_names);
        BitcaskBackend::insert_row_with_txn_impl(self, table, &row, txn_id)
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = get_field_names(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(k, v)| (*k, hashmap_to_row(*k, v, &field_names)))
            .collect();
        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        BitcaskBackend::get_raw_impl(self, table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        BitcaskBackend::get_impl(self, table, key)
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        BitcaskBackend::update_binary_impl(self, table, key, updates)
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        BitcaskBackend::update_impl(self, table, key, values)
    }

    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_with_txn_impl(self, table, key, values, txn_id)
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_impl(self, table, key, atomic_data)
    }

    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_with_txn_impl(self, table, key, atomic_data, txn_id)
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        BitcaskBackend::delete_impl(self, table, key)
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        BitcaskBackend::delete_with_txn_impl(self, table, key, txn_id)
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        BitcaskBackend::scan_raw_impl(self, table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_impl(self, table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_projected_impl(self, table, fields)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_filtered_hashmap_impl(self, table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_range_impl(self, table, start, end)
    }

    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        BitcaskBackend::find_range_sorted_impl(self, field, low, high)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        BitcaskBackend::count_impl(self, table)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        BitcaskBackend::list_tables_impl(self)
    }

    fn flush(&self) -> PksResult<()> {
        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn apply_camal_config(
        &self,
        memtable_size: usize,
        batch_count: usize,
        flush_interval_ms: u64,
    ) -> PksResult<()> {
        self.engine
            .apply_camal_config(memtable_size, batch_count, flush_interval_ms)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn set_region_size(&self, bytes: u64) -> PksResult<()> {
        self.engine.set_max_region_bytes(bytes);
        Ok(())
    }

    fn set_gc_threshold(&self, threshold: usize) -> PksResult<()> {
        self.gc_sealed_threshold
            .store(threshold, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "事务 {} 已存在",
                txn_id
            )));
        }

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: HashMap::new(),
        };

        txns.insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        txn.status = TransactionStatus::Committed;
        // H97 修复：commit 后清理 snapshot，避免 snapshot 内存泄漏
        txn.snapshot.clear();
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        // A63: 收集受影响的表，用于后续清理索引副作用
        let mut affected_tables: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (key, bytes) in &txn.snapshot {
            let parts: Vec<&str> = key.split('\x00').collect();
            if parts.len() >= 2 {
                // A76: insert 快照格式 "insert:{table}\x00{key}" → rollback 时删除该行
                if parts[0].starts_with("insert:") {
                    let table = &parts[0]["insert:".len()..];
                    affected_tables.insert(table.to_string());
                    if let Ok(key_val) = parts[1].parse::<i64>() {
                        self.engine
                            .remove(table, &key_val.to_le_bytes())
                            .map_err(|e| PksError::StorageError(e.to_string()))?;
                        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
                            table_cache.remove(&key_val);
                        }
                    }
                } else if let Ok(key_val) = parts[1].parse::<i64>() {
                    // 普通更新/删除快照 → 恢复旧值
                    let table = parts[0];
                    affected_tables.insert(table.to_string());
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)
                        .map_err(|e| PksError::StorageError(e.to_string()))?;
                    if let Some(row) = deserialize_row(bytes, table) {
                        self.record_cache
                            .write()
                            .entry(table.to_string())
                            .or_default()
                            .insert(key_val, Arc::new(row));
                    }
                }
            }
        }

        // A63: 清理受影响表的 block_indexes（ZoneMap），
        // 因为 insert/update/remove 后 ZoneMap 统计可能过时，清除后下次查询不走块级裁剪（安全降级）
        if !affected_tables.is_empty() {
            let mut bm = self.block_indexes.write().unwrap();
            for table in &affected_tables {
                bm.remove(table);
            }
            tracing::debug!(
                txn_id,
                affected_tables = ?affected_tables,
                "A63: rollback 清理受影响表的 block_indexes"
            );
        }

        txn.status = TransactionStatus::RolledBack;
        // H97 修复：rollback 后清理 snapshot，避免 snapshot 内存泄漏
        txn.snapshot.clear();
        Ok(())
    }
}
