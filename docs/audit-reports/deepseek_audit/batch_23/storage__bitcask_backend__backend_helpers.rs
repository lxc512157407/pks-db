//! Bitcask 后端事务生命周期辅助方法。
//!
//! 从 backend_impl.rs 拆分而来，集中实现 begin/commit/rollback 的核心逻辑，
//! trait 实现仅做薄委托，保持 StorageBackend impl 块简洁。
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_with_graph;
use crate::storage::pks_backend::{Transaction, TransactionStatus};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

impl BitcaskBackend {
    /// 开启事务：在 transactions 表中登记新事务，分配时间戳，重复 txn_id 视为错误。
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

        // W7: 分配 begin_ts。当前用于 commit_ts 递增基线；
        // 注意：读路径尚未按 begin_ts 做 MVCC 可见性过滤（SI 未完整落地），
        // 此时间戳暂不参与 read-your-writes 判定，勿据此假设已隔离。
        let begin_ts = self.timestamp_oracle.begin();

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: HashMap::new(),
            begin_ts,
            commit_ts: None,
        };

        txns.insert(txn_id.to_string(), txn.clone());

        // Phase 4：持久化事务登记，使崩溃后该事务可被识别为「需 undo」。
        // 落盘必须在任何该事务的数据写入之前完成（ARIES WAL 规则）。
        // 失败必须传播：若 begin 持久化失败，后续 insert 的幻影数据将无法回滚。
        if let Ok(mut journal) = self.txn_journal.lock() {
            journal
                .begin_txn(txn_id)
                .map_err(|e| PksError::StorageError(format!("持久化事务 begin 失败: {}", e)))?;
        }

        Ok(txn)
    }

    /// 提交事务：状态校验后 flush 引擎，分配 commit_ts，并从事务表移除已结束事务。
    pub(crate) fn commit_impl(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        let begin_ts = txn.begin_ts;

        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // W7: 分配 commit_ts 并从活跃集合移除
        self.timestamp_oracle.commit(begin_ts);

        txns.remove(txn_id);

        // Phase 4：数据已 flush 落盘且事务已从活跃集合移除 → 持久化 Committed 终态。
        // 顺序至关重要：必须先 flush 数据再标记 Committed，否则「先标 committed 后崩溃
        // 但数据未 flush」会让重启误保留本应存在的数据为「已提交」却丢数据。
        // 这里是 commit 的唯一持久化点，错误必须传播（标记失败 = 崩溃恢复不确定）。
        if let Ok(mut journal) = self.txn_journal.lock() {
            journal
                .mark_committed(txn_id)
                .map_err(|e| PksError::StorageError(format!("持久化事务提交状态失败: {}", e)))?;
        }

        Ok(())
    }

    /// 回滚事务：遍历快照恢复旧值或删除 insert 类记录，并移除已结束事务。
    pub(crate) fn rollback_impl(&self, txn_id: &str) -> PksResult<()> {
        let (snapshot, begin_ts) = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

            let txn = txns
                .get(txn_id)
                .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

            if txn.status != TransactionStatus::Active {
                return Err(PksError::TransactionError(format!(
                    "事务 {} 状态无效",
                    txn_id
                )));
            }

            (txn.snapshot.clone(), txn.begin_ts)
        };

        // A63: 收集受影响的表，用于后续清理索引副作用
        let mut affected_tables: HashSet<String> = HashSet::new();

        for (key, bytes) in &snapshot {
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
                    // 先解封 sealed bytes 再反序列化（rollback bug 修复：
                    // snapshot 存的是 sealed 格式，不能直接 deserialize）
                    if let Ok(plain) = self.open_value_bytes(bytes) {
                        if let Some(row) =
                            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc())
                        {
                            self.record_cache
                                .write()
                                .entry(table.to_string())
                                .or_default()
                                .insert(key_val, Arc::new(row));
                        }
                    }
                }
            }
        }

        // W7: 从活跃事务集合移除
        self.timestamp_oracle.rollback(begin_ts);

        self.transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?
            .remove(txn_id);

        // Phase 4：数据已还原且事务已移除 → 持久化 RolledBack 终态并 GC 清理 undo。
        // 同理，rollback undo 完成后再标记，避免「未 undo 完即崩溃」时重启重复 undo
        //（即便重复也幂等，但顺序正确更稳妥）。
        if let Ok(mut journal) = self.txn_journal.lock() {
            journal
                .mark_rolled_back(txn_id)
                .map_err(|e| PksError::StorageError(format!("持久化事务回滚状态失败: {}", e)))?;
        }

        Ok(())
    }
}
