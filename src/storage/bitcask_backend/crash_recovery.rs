//! Phase 4 崩溃恢复：重启时对未提交事务回放 undo。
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
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_with_graph;

impl BitcaskBackend {
    /// Phase 4：重启时回放所有未提交事务的 undo。
    ///
    /// 仅对持久化后端有意义（内存后端 `txn_journal` 为 disabled，本方法 no-op）。
    /// 在 `open_path` 末尾、对外提供服务前调用。
    ///
    /// 幂等：undo 操作本身幂等（删已删行 / 覆盖同值），二次崩溃重跑无害。
    pub(crate) fn recover_pending_txns(&self) -> PksResult<()> {
        let pending = {
            let journal = match self.txn_journal.lock() {
                Ok(j) => j,
                Err(_) => {
                    tracing::error!("txn_journal 锁中毒，跳过崩溃恢复 undo");
                    return Ok(());
                }
            };
            if !journal.enabled() {
                return Ok(()); // 内存后端：无持久化事务，无需恢复
            }
            // pending_undo 返回引用，clone 出来避免长期持锁（undo 耗时不可控）
            journal
                .pending_undo()
                .into_iter()
                .map(|r| (r.txn_id.clone(), r.undo.clone()))
                .collect::<Vec<_>>()
        };

        if pending.is_empty() {
            return Ok(());
        }

        tracing::info!(
            pending_txn_count = pending.len(),
            "崩溃恢复：发现未提交事务，开始回放 undo"
        );

        let mut undone_count = 0usize;
        let mut failed_count = 0usize;
        let mut txn_ids_done: Vec<String> = Vec::new();

        for (txn_id, undo_entries) in pending {
            for entry in &undo_entries {
                let parts: Vec<&str> = entry.snapshot_key.split('\x00').collect();
                if parts.len() < 2 {
                    tracing::warn!(
                        txn_id = %txn_id,
                        key = %entry.snapshot_key,
                        "undo 条目格式非法，跳过"
                    );
                    failed_count += 1;
                    continue;
                }
                if parts[0].starts_with("insert:") {
                    // 删除幻影 insert
                    let table = &parts[0]["insert:".len()..];
                    match parts[1].parse::<i64>() {
                        Ok(key_val) => {
                            if let Err(e) = self
                                .engine
                                .remove(table, &key_val.to_le_bytes())
                                .map_err(|e| PksError::StorageError(e.to_string()))
                            {
                                tracing::warn!(
                                    txn_id = %txn_id,
                                    table = table,
                                    key = key_val,
                                    error = %e,
                                    "undo insert-remove 失败（可能行已不存在，幂等）"
                                );
                            } else {
                                undone_count += 1;
                            }
                            // 清理 record_cache（与 rollback_impl 一致）
                            if let Some(table_cache) = self.record_cache.write().get_mut(table) {
                                table_cache.remove(&key_val);
                            }
                        }
                        Err(_) => {
                            tracing::warn!(key = parts[1], "undo insert key 解析失败，跳过");
                            failed_count += 1;
                        }
                    }
                } else {
                    // 恢复被 update/delete 覆盖的旧值
                    let table = parts[0];
                    match parts[1].parse::<i64>() {
                        Ok(key_val) => {
                            if let Err(e) = self
                                .engine
                                .insert(table, &key_val.to_le_bytes(), &entry.old_bytes)
                                .map_err(|e| PksError::StorageError(e.to_string()))
                            {
                                tracing::warn!(
                                    txn_id = %txn_id,
                                    table = table,
                                    key = key_val,
                                    error = %e,
                                    "undo update-restore 失败"
                                );
                                failed_count += 1;
                            } else {
                                undone_count += 1;
                                // 同步 record_cache（与 rollback_impl 一致：恢复旧值行）。
                                // 仅在 entity_graph 包含该表 schema 时才反序列化入缓存：
                                // recover_pending_txns 在 open_path 内部运行，此时 entity_graph
                                // 可能尚未被调用方注入（测试直接 open_path 场景）。
                                // 跳过不表示恢复失败——engine 数据已正确还原，record_cache
                                // 会在首次 get（schema 注入后）按正常路径懒加载。
                                let graph = self.entity_graph_arc();
                                if graph.contains_key(table) {
                                    if let Ok(plain) = self.open_value_bytes(&entry.old_bytes) {
                                        if let Some(row) = deserialize_row_with_graph(
                                            &plain,
                                            table,
                                            &graph,
                                        ) {
                                            self.record_cache
                                                .write()
                                                .entry(table.to_string())
                                                .or_default()
                                                .insert(key_val, std::sync::Arc::new(row));
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            tracing::warn!(key = parts[1], "undo update key 解析失败，跳过");
                            failed_count += 1;
                        }
                    }
                }
            }
            txn_ids_done.push(txn_id);
        }

        // 清理 journal 中已处理的事务记录（写回 RolledBack 终态）
        {
            if let Ok(mut journal) = self.txn_journal.lock() {
                for txn_id in &txn_ids_done {
                    if let Err(e) = journal.mark_rolled_back(txn_id) {
                        tracing::warn!(txn_id = %txn_id, error = %e, "清理 journal 事务记录失败");
                    }
                }
            }
        }

        // 恢复完成后 flush 一次，确保 undo 物化到 journal 落盘（防二次崩溃）
        if let Err(e) = self.engine.flush() {
            tracing::warn!(error = %e, "崩溃恢复后 flush 失败");
        }

        // 🟠-2 修复：undo 失败(幻影行残留 / 旧值未恢复)不应静默带脏启动。
        // 若 failed_count > 0,返回 Err 让运维介入,而非伪装成功。
        if failed_count > 0 {
            return Err(PksError::StorageError(format!(
                "崩溃恢复 undo 失败: {} 条 undo 未成功(幻影行/旧值残留)，数据库带脏数据启动",
                failed_count
            )));
        }

        tracing::info!(
            undone = undone_count,
            failed = failed_count,
            txns = txn_ids_done.len(),
            "崩溃恢复 undo 完成"
        );

        Ok(())
    }
}
