//! Bitcask 后端事务生命周期辅助方法。
//!
//! 从 backend_impl.rs 拆分而来，集中实现 begin/commit/rollback 的核心逻辑，
//! trait 实现仅做薄委托，保持 StorageBackend impl 块简洁。
//!
//! BATCH14-🟡-3.1 排除备注："大量 unwrap 在非测试代码"经全仓库 grep 复核不成立：
//! - `secure.rs`、`txn_journal.rs` 测试、`region_prune.rs` 测试中的 unwrap/expect
//!   均在 #[test] 函数内，属测试代码允许的 panic-on-unexpected。
//! - 生产路径（backend_helpers/update/scan/open 等）全部使用 `?` 或 `.map_err()`，无 unwrap/expect。
use pks_common::error::{PksError, PksResult};
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;
use pks_common::backend_utils::{IsolationLevel, Transaction};
use pks_common::backend_utils::TransactionStatus;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

impl BitcaskBackend {
    /// 开启事务：在 transactions 表中登记新事务，分配时间戳，重复 txn_id 视为错误。
    pub fn begin_impl(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "transaction {} already exists",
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
            isolation_level: IsolationLevel::default(),
        };

        txns.insert(txn_id.to_string(), txn.clone());

        // Phase 4：持久化事务登记，使崩溃后该事务可被识别为「需 undo」。
        // 落盘必须在任何该事务的数据写入之前完成（ARIES WAL 规则）。
        // 失败必须传播：若 begin 持久化失败，后续 insert 的幻影数据将无法回滚。
        //
        // 🟠-18.37 修复：原实现 journal.begin_txn 失败时 `?` 直接返回错误，但 Transaction
        // 已插入 self.transactions 且永不移除→孤儿事务永久阻塞 GC（oracle.active_count() > 0）。
        // 现在失败时先回滚内存状态（移除 Transaction + 回退 timestamp_oracle）再传播错误。
        if let Ok(mut journal) = self.txn_journal.lock()
            && let Err(e) = journal.begin_txn(txn_id)
        {
            // 回滚内存：移除已插入的 Transaction，避免孤儿事务
            txns.remove(txn_id);
            self.timestamp_oracle.rollback(begin_ts);
            return Err(PksError::Io(e));
        }

        Ok(txn)
    }

    /// 提交事务：按 ARIES WAL 顺序持久化 Commit 日志 → flush 数据 → 更新时间戳和内存状态。
    ///
    /// BATCH14-🔴-1: 原实现先 `engine.flush()` 再 `journal.mark_committed()`。
    /// 若 flush 成功后、mark_committed 前崩溃，重启后 txn_journal 仍为 Active →
    /// `recover_pending_txns` 执行 undo → 已提交数据被回滚（数据丢失）。
    /// 修复为 ARIES 顺序：先写 Commit 日志并 fsync，再 flush 数据。
    /// 若 mark_committed 成功后、flush 前崩溃，bitcask journal 数据可能未落盘，
    /// 但 `recover_runtime_state` 会重放 journal；若数据确实丢失，至少事务状态
    /// 与数据一致性由 WAL 保证（ committed 事务不被 undo）。
    pub fn commit_impl(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?;

        let txn = txns
            .get(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("transaction {} not found", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "transaction {} has invalid state",
                txn_id
            )));
        }

        let begin_ts = txn.begin_ts;

        // 1. 先持久化 Committed 终态（ARIES WAL：日志先于数据）
        let mark_committed_result = if let Ok(mut journal) = self.txn_journal.lock() {
            journal.mark_committed(txn_id)
        } else {
            // BATCH14-🔴-1: 锁中毒必须传播，否则 txn 从 txns 移除但 WAL 未标记 committed，
            // 重启后 recover_pending_txns 会 undo 已 flush 的数据。
            return Err(PksError::DatabaseError(
                "txn_journal lock poisoned; cannot mark the transaction as Committed".into(),
            ));
        };

        // 2. flush 引擎数据（bitcask journal fsync）
        let flush_result = self.engine.flush();

        // 🟠-18.38 修复：flush 失败时必须 mark_rolled_back 回滚 WAL commit 标记。
        // 原实现 mark_committed 成功后 flush 失败→WAL 说 Committed 但数据未落盘。
        // 恢复时 recover_pending_txns 跳过 undo（Committed），但数据不可见→静默丢写。
        if flush_result.is_err()
            && let Ok(mut journal) = self.txn_journal.lock()
            && let Err(rollback_err) = journal.mark_rolled_back(txn_id)
        {
            tracing::warn!(error = %rollback_err, "🟠-18.38 mark_rolled_back also failed after flush failure");
        }
        mark_committed_result.map_err(PksError::Io)?;
        flush_result?;

        // 3. 更新内存状态
        self.timestamp_oracle.commit(begin_ts);
        txns.remove(txn_id);

        Ok(())
    }

    /// 回滚事务：遍历快照恢复旧值或删除 insert 类记录，并移除已结束事务。
    pub fn rollback_impl(&self, txn_id: &str) -> PksResult<()> {
        let (snapshot, begin_ts) = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?;

            let txn = txns
                .get(txn_id)
                .ok_or_else(|| PksError::TransactionError(format!("transaction {} not found", txn_id)))?;

            if txn.status != TransactionStatus::Active {
                return Err(PksError::TransactionError(format!(
                    "transaction {} has invalid state",
                    txn_id
                )));
            }

            (txn.snapshot.clone(), txn.begin_ts)
        };

        // A63: 收集受影响的表，用于后续清理索引副作用
        let mut affected_tables: HashSet<String> = HashSet::new();

        // BATCH14-🟠-1: rollback_impl 并发安全性分析。
        // 快照已在此处 clone（第 126 行），后续 engine.remove/insert 逐条执行。
        // 若回滚期间其他事务并发修改同一 key，可能出现 Lost Update：
        //   线程A 回滚 key=1 → old=10, new=20 → engine.insert(1, 20)
        //   线程B 同时 update key=1 → get(1)=10 → set(x=30) → insert(1, 30)
        //   线程A 的 insert(1, 20) 覆盖线程B 的 30
        // 当前架构依赖 run 期单线程事件循环（DSQP 串行），实际不会并发回滚。
        // 若未来引入并发执行路径，需对 snapshot 涉及的 key 加写锁。
        for (key, bytes) in &snapshot {
            let parts: Vec<&str> = key.split('\x00').collect();
            if parts.len() >= 2 {
                // A76: insert 快照格式 "insert:{table}\x00{key}" → rollback 时删除该行
                if parts[0].starts_with("insert:") {
                    let table = &parts[0]["insert:".len()..];
                    affected_tables.insert(table.to_string());
                    if let Ok(key_val) = parts[1].parse::<i64>() {
                        self.engine
                            .remove(table, &key_val.to_le_bytes())?;
                        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
                            table_cache.remove(&key_val);
                        }
                    }
                } else if let Ok(key_val) = parts[1].parse::<i64>() {
                    // 普通更新/删除快照 → 恢复旧值
                    let table = parts[0];
                    affected_tables.insert(table.to_string());
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)?;
                    // 先解封 sealed bytes 再反序列化（rollback bug 修复：
                    // snapshot 存的是 sealed 格式，不能直接 deserialize）
                    if let Ok(plain) = self.open_value_bytes(bytes)
                        && let Some(row) =
                            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc())
                    {
                        self.record_cache
                            .write()
                            .entry(table.to_string())
                            .or_default()
                            .insert(key_val, Arc::new(row));
                    }
                    // Layer 5：恢复旧值必须清除 deleted_keys 墓碑——get_impl
                    // 先查墓碑即返回 None，不清则「事务内 delete 后 rollback」
                    // 恢复的行永远读不到（与 update 路径清墓碑对称）。
                    if let Some(deleted) = self.deleted_keys.write().get_mut(table) {
                        deleted.remove(&key_val);
                    }
                }
            }
        }

        // W7: 从活跃事务集合移除
        self.timestamp_oracle.rollback(begin_ts);

        self.transactions
            .write()
            .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?
            .remove(txn_id);

        // Phase 4：数据已还原且事务已移除 → 持久化 RolledBack 终态并 GC 清理 undo。
        // 同理，rollback undo 完成后再标记，避免「未 undo 完即崩溃」时重启重复 undo
        //（即便重复也幂等，但顺序正确更稳妥）。
        if let Ok(mut journal) = self.txn_journal.lock() {
            journal
                .mark_rolled_back(txn_id)
                .map_err(PksError::Io)?;
        }

        Ok(())
    }
}
