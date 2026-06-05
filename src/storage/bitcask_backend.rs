/// 自研 Bitcask 引擎后端 - 实现 StorageBackend trait
///
/// 替代 emdb_backend.rs，使用自研 PksEngine
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::emdb_backend::{Row, StorageBackend, Transaction, TransactionStatus};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

/// 自研 Bitcask 存储后端
pub struct BitcaskBackend {
    engine: PksEngine,
    transactions: RwLock<HashMap<String, Transaction>>,
}

impl BitcaskBackend {
    /// 打开内存数据库
    pub fn open_memory() -> PksResult<Self> {
        let engine = PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
        })
    }

    /// 打开持久化数据库
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine = PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
        })
    }

    /// 确保命名空间存在
    fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            self.engine
                .create_namespace(table)
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        Ok(())
    }

    /// 保存到事务快照
    fn save_to_snapshot(&self, table: &str, key: i64, old_bytes: &[u8]) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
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
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }
}

impl StorageBackend for BitcaskBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("使用 BitcaskBackend::open_path() 或 open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        self.ensure_namespace(&entity.table_name)?;
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let row = Row { key, values };
        let data = serde_json::to_vec(&row)?;
        let key_bytes = key.to_le_bytes();
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let row = Row {
                    key: *key,
                    values: values.clone(),
                };
                let data = serde_json::to_vec(&row).unwrap();
                (key.to_le_bytes().to_vec(), data)
            })
            .collect();
        self.engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Row>> {
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => {
                let row: Row = serde_json::from_slice(&bytes)?;
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut existing = HashMap::new();
        if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            if let Ok(row) = serde_json::from_slice::<Row>(&bytes) {
                existing = row.values;
            }
        }

        for (k, v) in values {
            existing.insert(k, v);
        }

        let row = Row { key, values: existing };
        let data = serde_json::to_vec(&row)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 获取旧值并保存到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut existing = HashMap::new();
        if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            if let Ok(row) = serde_json::from_slice::<Row>(&bytes) {
                existing = row.values;
            }
        }

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = existing.get_mut(k) {
                    crate::storage::emdb_backend::apply_update_operation_to_value(
                        existing_val, &op,
                    )?;
                }
            } else {
                existing.insert(k.clone(), v.clone());
            }
        }

        let row = Row { key, values: existing };
        let data = serde_json::to_vec(&row)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();

        // 保存旧值到事务快照
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let entries = self
            .engine
            .iter(table)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        let mut rows: Vec<Row> = entries
            .into_iter()
            .filter_map(|(_, value_bytes)| serde_json::from_slice::<Row>(&value_bytes).ok())
            .collect();
        rows.sort_by_key(|r| r.key);
        Ok(rows)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let entries = self
            .engine
            .iter_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = i64::from_le_bytes(key.try_into().unwrap());
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let mut rows: Vec<Row> = entries
            .into_iter()
            .filter_map(|(_, value_bytes)| serde_json::from_slice::<Row>(&value_bytes).ok())
            .collect();
        rows.sort_by_key(|row| row.key);
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn flush(&self) -> PksResult<()> {
        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))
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

        // 恢复快照数据
        for (key, bytes) in &txn.snapshot {
            let parts: Vec<&str> = key.split(':').collect();
            if parts.len() >= 2 {
                if let Ok(key_val) = parts[1].parse::<i64>() {
                    let table = parts[0];
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)
                        .map_err(|e| PksError::StorageError(e.to_string()))?;
                }
            }
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_scan_range_uses_key_filter() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();

        for key in -5..5 {
            backend
                .insert("items", key, HashMap::from([("value".into(), json!(key))]))
                .unwrap();
        }

        let rows = backend.scan_range("items", -2, 3).unwrap();
        let keys: Vec<i64> = rows.into_iter().map(|row| row.key).collect();
        assert_eq!(keys, vec![-2, -1, 0, 1, 2]);
    }
}
