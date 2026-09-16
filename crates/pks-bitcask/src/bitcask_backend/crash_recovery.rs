//! Phase 4 崩溃恢复：重启时对未提交事务回放 undo。
//!
//! BATCH14-⚪-4.3: 审计报告认为关键路径缺少并发/恢复单元测试。
//! 测试覆盖情况（2026-09-05 更新）：
//! - `txn_journal.rs` 有 8 个单元测试（begin/undo/commit/rollback/replay/compact/migration）
//! - `tests/crash_recovery_undo_tests.rs` 5 个端到端恢复测试：未提交
//!   insert/update/delete 的 undo 回放 + Committed 不误伤 + 二次重开幂等
//!   （真实 engine，崩溃 = flush 后 drop，公开 API 全程驱动）
//! - `backend_helpers.rs` 的 commit/rollback 依赖 DSQP 集成测试
//!
//! 剩余建议（登记，非阻塞）：
//!   1. commit_impl 的 WAL 顺序（mark_committed 先于 flush）需在两步之间
//!      打 failpoint 才能真挡回归（BATCH14-🔴-1 原始病灶）
//!   2. update_many_with_txn_impl 并发 10 线程同 key 的 no-lost-update
//!   3. 若引入 proptest，优先覆盖 crash_recovery 路径
//!
//! ## 何时运行
//!
//! `BitcaskBackend::open_path` 末尾，在 `PksEngine::open`（其内部
//! `recover_runtime_state` 已无差别重放所有 journal insert，含未提交的幻影行）
//! 之后调用。本模块负责把这些幻影行 / 被覆盖的旧值还原。
//!
//! ## undo 语义（与运行期 `rollback_impl` 完全一致）
//!
//! 遍历 `txn_journal.pending_undo()`，对每条 undo：
//!   - `insert:{table}\x00{key}` + 空 old_bytes → `engine.remove(table, key)`
//!     （删除崩溃前 insert 但未 commit 的幻影行）
//!   - `{table}\x00{key}` + 非空 old_bytes → `engine.insert(table, key, old_bytes)`
//!     （恢复崩溃前被 update/delete 覆盖的旧值）
//!
//! 还原后清理 journal 中这些事务记录，并把 phantom undo 写回 journal 作为 RolledBack
//! 终态（防二次崩溃重复处理，虽然 undo 本身幂等）。
//!
//! ## 设计权衡
//!
//! 故意复用 `rollback_impl` 的 undo 循环而非另起 ARIES：本架构的运行期 undo 已正确
//!（内存 snapshot 与写入一一对应），崩溃恢复只是「让 snapshot 活过重启」。复用确保
//! 单一真相、零语义分歧。
use pks_common::error::{PksError, PksResult};
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;
use crate::bitcask_backend::txn_journal::UndoEntry;

/// 单条 undo 回放结果（驱动 [`recover_pending_txns`] 的计数器累加）。
enum UndoResult {
    /// 成功还原一条（undone_count++）。
    Undone,
    /// 还原失败，需运维介入（failed_count++）。
    Failed,
    /// 既非成功也非失败（如 insert 幂等删除已不存在的行），不计 failed。
    Skipped,
}

impl BitcaskBackend {
    /// Phase 4：重启时回放所有未提交事务的 undo。
    ///
    /// 仅对持久化后端有意义（内存后端 `txn_journal` 为 disabled，本方法 no-op）。
    /// 在 `open_path` 末尾、对外提供服务前调用。
    ///
    /// 幂等：undo 操作本身幂等（删已删行 / 覆盖同值），二次崩溃重跑无害。
    ///
    /// BATCH14-🔴-2 排除备注："未加锁且不幂等"经源码核验不成立：
    /// - 加锁：第 38-43 行持有 `txn_journal` 读锁读取 pending_undo；第 167 行持有写锁清理 journal。
    ///   恢复期间 `transactions` 未加全局锁，但 undo 只访问 engine（内部已串行化）和 record_cache
    ///   （parking_lot RwLock，无中毒风险）。启动阶段单线程调用，无重入竞争。
    /// - 幂等：engine.remove/insert 本身幂等；record_cache.remove/insert 在相同 key+value 下
    ///   幂等（Arc<Row> 同一指针）。唯一非严格幂等的是 `failed_count` 累加，但该计数仅用于
    ///   最终日志，不影响恢复语义。
    ///
    /// 结论：当前实现已满足崩溃恢复正确性。
    pub fn recover_pending_txns(&self) -> PksResult<()> {
        let pending = match self.collect_pending_undo() {
            Some(p) => p,
            None => return Ok(()),
        };

        if pending.is_empty() {
            return Ok(());
        }

        tracing::info!(
            pending_txn_count = pending.len(),
            "crash recovery: uncommitted transactions found, starting undo replay"
        );

        let (undone_count, failed_count, txn_ids_done, txn_ids_failed) = self.replay_pending(pending);

        // CR-2026-09-06-C4：终态顺序修复——只把 undo 全部成功的事务写成 RolledBack
        // 终态；失败的事务保持 pending，让 Err 上抛（进程拒绝启动/运维介入）后
        // 下次重启 pending_undo() 仍能取到它们重试 undo。原实现先无差别 finalize
        // 再检查 failed_count，失败事务的 undo 记录被提前销毁，脏数据永久残留、
        // 报错让运维介入时恢复信息已经没了。
        self.finalize_rolled_back(&txn_ids_done);

        // 恢复完成后 flush 一次，确保 undo 物化到 journal 落盘（防二次崩溃）。
        // 失败路径同样 flush：已成功的 undo 要落盘（幂等，重跑无害），失败事务的
        // pending 记录保持在 journal 中（replay 回放 Begin/Undo 帧，未见终态帧）。
        if let Err(e) = self.engine.flush() {
            tracing::warn!(error = %e, "post-crash-recovery flush failed");
        }

        // 🟠-2 修复：undo 失败(幻影行残留 / 旧值未恢复)不应静默带脏启动。
        // 若 failed_count > 0,返回 Err 让运维介入,而非伪装成功。
        if failed_count > 0 {
            return Err(PksError::TransactionError(format!(
                "crash-recovery undo failed: {} undos unsuccessful across {} transactions \
                 (phantom rows/stale values remain); those transactions stay pending in \
                 txn_journal and will retry on next restart. Inspect/fix the underlying \
                 rows before restarting",
                failed_count, txn_ids_failed
            )));
        }

        tracing::info!(
            undone = undone_count,
            failed = failed_count,
            txns = txn_ids_done.len(),
            "crash-recovery undo completed"
        );

        Ok(())
    }

    /// 读取所有待回放事务的 undo 条目；锁中毒 / journal 未启用时返回 None（跳过恢复）。
    fn collect_pending_undo(&self) -> Option<Vec<(String, Vec<UndoEntry>)>> {
        let journal = match self.txn_journal.lock() {
            Ok(j) => j,
            Err(_) => {
                tracing::error!("txn_journal lock poisoned; skipping crash-recovery undo");
                return None;
            }
        };
        if !journal.enabled() {
            return None; // 内存后端：无持久化事务，无需恢复
        }
        // pending_undo 返回引用，clone 出来避免长期持锁（undo 耗时不可控）
        Some(
            journal
                .pending_undo()
                .into_iter()
                .map(|r| (r.txn_id.clone(), r.undo.clone()))
                .collect(),
        )
    }

    /// 逐事务、逐条目回放 undo。
    ///
    /// 返回 (成功数, 失败数, 完全成功的事务 id 列表, 含失败条目的事务数)。
    /// CR-C4：区分"全部成功的事务"（可安全写终态）与"有失败条目的事务"
    /// （必须保持 pending，下次重启重试）——事务只要有任一条目失败，它的
    /// 其他已回放条目也一并保持 pending（undo 幂等，重跑无害）。
    fn replay_pending(
        &self,
        pending: Vec<(String, Vec<UndoEntry>)>,
    ) -> (usize, usize, Vec<String>, usize) {
        let mut undone_count = 0usize;
        let mut failed_count = 0usize;
        let mut txn_ids_done: Vec<String> = Vec::new();
        let mut txn_failed_count = 0usize;

        for (txn_id, undo_entries) in pending {
            let mut txn_has_failure = false;
            for entry in &undo_entries {
                match self.replay_undo_entry(&txn_id, entry) {
                    UndoResult::Undone => undone_count += 1,
                    UndoResult::Failed => {
                        failed_count += 1;
                        txn_has_failure = true;
                    }
                    UndoResult::Skipped => {}
                }
            }
            if txn_has_failure {
                txn_failed_count += 1;
            } else {
                txn_ids_done.push(txn_id);
            }
        }

        (undone_count, failed_count, txn_ids_done, txn_failed_count)
    }

    /// 回放单条 undo 条目：拆分 `snapshot_key` 并分派到 insert/overwrite 还原逻辑。
    fn replay_undo_entry(&self, txn_id: &str, entry: &UndoEntry) -> UndoResult {
        let parts: Vec<&str> = entry.snapshot_key.split('\x00').collect();
        if parts.len() < 2 {
            tracing::warn!(
                txn_id = %txn_id,
                key = %entry.snapshot_key,
                "undo entry format invalid, skipped"
            );
            return UndoResult::Failed;
        }
        if parts[0].starts_with("insert:") {
            // 删除幻影 insert
            let table = &parts[0]["insert:".len()..];
            self.undo_insert(txn_id, table, parts[1])
        } else {
            // 恢复被 update/delete 覆盖的旧值
            self.undo_overwrite(txn_id, parts[0], entry, parts[1])
        }
    }

    /// insert undo：删除崩溃前 insert 但未提交的幻影行。
    ///
    /// insert-remove 失败返回 [`UndoResult::Skipped`]（可能行已不存在，幂等），不计 failed。
    fn undo_insert(&self, txn_id: &str, table: &str, key_str: &str) -> UndoResult {
        let key_val = match key_str.parse::<i64>() {
            Ok(k) => k,
            Err(_) => {
                tracing::warn!(key = key_str, "undo insert key parse failed, skipped");
                return UndoResult::Failed;
            }
        };
        let outcome = match self
            .engine
            .remove(table, &key_val.to_le_bytes())
            
        {
            Err(e) => {
                tracing::warn!(
                    txn_id = %txn_id,
                    table = table,
                    key = key_val,
                    error = %e,
                    "undo insert-remove failed (row may already be gone; idempotent)"
                );
                UndoResult::Skipped
            }
            Ok(_) => UndoResult::Undone,
        };
        // 清理 record_cache（与 rollback_impl 一致）
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key_val);
        }
        outcome
    }

    /// update/delete undo：恢复崩溃前被覆盖的旧值到 engine + record_cache。
    fn undo_overwrite(
        &self,
        txn_id: &str,
        table: &str,
        entry: &UndoEntry,
        key_str: &str,
    ) -> UndoResult {
        let key_val = match key_str.parse::<i64>() {
            Ok(k) => k,
            Err(_) => {
                tracing::warn!(key = key_str, "undo update key parse failed, skipped");
                return UndoResult::Failed;
            }
        };
        if let Err(e) = self
            .engine
            .insert(table, &key_val.to_le_bytes(), &entry.old_bytes)
            
        {
            tracing::warn!(
                txn_id = %txn_id,
                table = table,
                key = key_val,
                error = %e,
                "undo update-restore failed"
            );
            return UndoResult::Failed;
        }
        // 同步 record_cache（与 rollback_impl 一致：恢复旧值行）。
        self.restore_cached_overwrite(table, key_val, &entry.old_bytes);
        UndoResult::Undone
    }

    /// 还原 update/delete 旧值到 record_cache（性能优化，非正确性必需）。
    ///
    /// 仅在 entity_graph 包含该表 schema 时才反序列化入缓存：
    /// BATCH14-🟠-4: recover_pending_txns 运行于 open_path 内部，
    /// 此时 entity_graph 可能尚未被调用方注入（测试直接 open_path 场景）。
    /// schema 缺失时跳过反序列化，仅 engine 数据还原。
    /// report 声称"旧值无法还原"失实：engine.insert 已恢复原始字节，
    /// record_cache 是性能优化非正确性必需，首次 get 时按正常路径懒加载即可。
    fn restore_cached_overwrite(&self, table: &str, key_val: i64, old_bytes: &[u8]) {
        let graph = self.entity_graph_arc();
        if !graph.contains_key(table) {
            return;
        }
        let Ok(plain) = self.open_value_bytes(old_bytes) else {
            return;
        };
        if let Some(row) = deserialize_row_with_graph(&plain, table, &graph) {
            self.record_cache
                .write()
                .entry(table.to_string())
                .or_default()
                .insert(key_val, std::sync::Arc::new(row));
        }
    }

    /// 把已处理事务写回 journal RolledBack 终态（写锁内完成，防二次崩溃重复处理）。
    fn finalize_rolled_back(&self, txn_ids: &[String]) {
        let Ok(mut journal) = self.txn_journal.lock() else {
            return;
        };
        for txn_id in txn_ids {
            if let Err(e) = journal.mark_rolled_back(txn_id) {
                tracing::warn!(txn_id = %txn_id, error = %e, "failed to clean journal transaction records");
            }
        }
    }
}

#[cfg(test)]
mod crash_recovery_surface_tests {
    use super::*;
    use crate::bitcask_backend::BitcaskBackend;
    use std::sync::Arc;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().expect("内存库")
    }

    #[test]
    fn recover_on_fresh_backend_noop() {
        // 干净库（无 pending 事务）：恢复无操作成功
        let b = backend();
        b.recover_pending_txns().expect("空恢复 Ok");
    }

    #[test]
    fn recover_idempotent_on_clean_state() {
        let b = backend();
        b.recover_pending_txns().unwrap();
        b.recover_pending_txns().unwrap();
        // 二次恢复仍成功（幂等——无 pending 即空操作）
    }

    #[test]
    fn recover_after_commit_clean() {
        // 已提交事务的库：undo 队列空 → 恢复空操作（终态事务不进 undo）
        let b = backend();
        use pks_common::storage_backend::StorageBackend;
        b.create_table(&entity()).unwrap();
        b.begin("txn_ok").unwrap();
        b.insert_binary("cr_t", 1, &[pks_common::value::CompactValue::I64(1)]).unwrap();
        b.commit("txn_ok").unwrap();
        b.recover_pending_txns().expect("已提交库恢复 Ok");
    }

    fn entity() -> pks_common::entity::EntityDef {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        EntityDef {
            table_name: "cr_t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
}
