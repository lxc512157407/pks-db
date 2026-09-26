use super::*;
impl DsqpExecutor {
    /// 阶段1：逐条写存储（带 txn_id，走 txn_journal）。
    pub(crate) fn persist_writes(
        &self,
        table: &str,
        writes: &[(i64, crate::write_buffer::PendingWrite)],
        txn_id: &str,
    ) -> PksResult<()> {
        // plan41 §11.20：单机 DML 事务路径注入点（最后一个 failpoint 缺口）——
        // COMMIT 刷盘阶段1之前注入，验证 P2x 修复的失败路径清理契约：
        // flush 失败必须完整清理（存储回滚 + 释放锁 + 失效缓存），不得泄漏表写锁。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("txn_flush_workspace", |_| {
            Err(PksError::Internal(format!(
                "injected txn_flush_workspace failure (table {table})"
            )))
        });

        for (key, pw) in writes.iter() {
            match pw {
                crate::write_buffer::PendingWrite::Insert { values, .. } => {
                    self.storage
                        .insert_with_txn(table, *key, values.clone(), Some(txn_id))?;
                }
                crate::write_buffer::PendingWrite::Update {
                    values, put_mode, ..
                } => {
                    self.apply_update_storage(table, *key, values, *put_mode, txn_id)?;
                }
                crate::write_buffer::PendingWrite::Delete { .. } => {
                    self.storage.delete_with_txn(table, *key, Some(txn_id))?;
                }
            }
        }
        Ok(())
    }

    /// 🟡-17.24 修复：put_mode=true 用 replace 语义（整体替换），
    /// false 用 patch 语义（合并已有值）。
    pub(crate) fn apply_update_storage(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, serde_json::Value>,
        put_mode: bool,
        txn_id: &str,
    ) -> PksResult<()> {
        if put_mode {
            self.storage
                .replace_with_txn(table, key, values.clone(), Some(txn_id))?;
            return Ok(());
        }
        // PATCH 语义：合并存储中已有值
        let mut merged: HashMap<String, serde_json::Value> = self
            .storage
            .get(table, key)?
            .map(|row| {
                row.iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            })
            .unwrap_or_default();
        for (k, v) in values {
            merged.insert(k.clone(), v.clone());
        }
        self.storage
            .update_with_txn(table, key, merged, Some(txn_id))?;
        Ok(())
    }

    /// 阶段2：在 index_rebuild_lock 写锁保护下重建该表辅助索引（行已落盘）。
    pub(crate) fn rebuild_table_indexes(
        &self,
        table: &str,
        writes: &[(i64, crate::write_buffer::PendingWrite)],
    ) -> PksResult<()> {
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        for (key, pw) in writes.iter() {
            self.rebuild_index_for_write(table, *key, pw)?;
        }
        // G4 配套：COMMIT 已维护该表 GSI，标记已初始化防 ensure 重建重复压入
        self.gsi_mark_initialized(table);
        Ok(())
    }

    /// 单条写操作的辅助索引更新：Delete 清索引，Insert/Update 先清旧再重建。
    pub(crate) fn rebuild_index_for_write(
        &self,
        table: &str,
        key: i64,
        pw: &crate::write_buffer::PendingWrite,
    ) -> PksResult<()> {
        match pw {
            crate::write_buffer::PendingWrite::Delete { .. } => {
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                self.gsi_remove(key);
            }
            crate::write_buffer::PendingWrite::Insert { values, .. } => {
                // 先清旧索引值，再重建
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                let mut row_data = values.clone();
                self.rebuild_indexes(table, key, &mut row_data)?;
                // G1 修复：GSI 先 remove 再 update（原只 update，同值字段
                // 重复 ptr → SELECT 重复行）。Insert 分支同样需要：key 复用
                // （delete 后同 key 再 insert）时旧条目残留。
                self.gsi_remove(key);
                if let Ok(Some(row)) = self.storage.get(table, key) {
                    self.gsi_update(table, &row);
                }
            }
            crate::write_buffer::PendingWrite::Update { values, .. } => {
                // 先清旧索引值，再重建
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                // G1 修复：GSI 先 remove 再 update（同上 Insert 分支说明）。
                self.gsi_remove(key);
                // BATCH10-🔴-1 修复：Update 重建索引必须使用完整行。
                // 阶段1已将合并后的完整行写入存储，此处从存储读取最终行
                // 并叠加本次更新字段，确保向量/文本索引重建时数据完整。
                // 原代码直接用 values（仅含更新字段）会导致索引永久丢失：
                // remove_vector_index 删除了旧向量，但 row_data 不含 $vector 字段，
                // index_vector_if_present 无法重建向量索引；文本索引同理。
                let mut full_row: HashMap<String, serde_json::Value> = self
                    .storage
                    .get(table, key)?
                    .map(|row| {
                        row.iter()
                            .map(|(k, v)| (k.to_string(), v.to_json_value()))
                            .collect()
                    })
                    .unwrap_or_default();
                for (k, v) in values {
                    full_row.insert(k.clone(), v.clone());
                }
                self.rebuild_indexes(table, key, &mut full_row)?;
                // GSI 从存储读取最终行更新
                if let Ok(Some(row)) = self.storage.get(table, key) {
                    self.gsi_update(table, &row);
                }
            }
        }
        Ok(())
    }
}
