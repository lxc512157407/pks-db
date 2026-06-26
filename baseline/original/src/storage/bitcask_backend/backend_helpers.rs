//! Bitcask 后端事务生命周期辅助方法。
//!
//! 从 backend_impl.rs 拆分而来，集中实现 begin/commit/rollback 的核心逻辑，
//! trait 实现仅做薄委托，保持 StorageBackend impl 块简洁。
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row;
use crate::storage::pks_backend::{Transaction, TransactionStatus};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

impl BitcaskBackend {
    pub(crate) fn current_active_txn_id(&self) -> Option<String> {
        let txns = self.transactions.read().ok()?;
        txns.values()
            .find(|txn| txn.status == TransactionStatus::Active)
            .map(|txn| txn.txn_id.clone())
    }

    /// 开启事务：在 transactions 表中登记新事务，重复 txn_id 视为错误。
    pub(crate) fn begin_impl(&self, txn_id: &str) -> PksResult<Transaction> {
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

    /// 提交事务：状态校验后 flush 引擎，并清理 snapshot 释放内存。
    pub(crate) fn commit_impl(&self, txn_id: &str) -> PksResult<()> {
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

    /// 回滚事务：遍历快照恢复旧值或删除 insert 类记录，并清理受影响表的 ZoneMap。
    pub(crate) fn rollback_impl(&self, txn_id: &str) -> PksResult<()> {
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
        let mut affected_tables: HashSet<String> = HashSet::new();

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
            let mut bm = self.block_indexes.write();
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
