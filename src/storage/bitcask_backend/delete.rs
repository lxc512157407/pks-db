/// Bitcask 后端删除操作模块
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;

impl BitcaskBackend {
    /// 删除记录实现
    pub(crate) fn delete_impl(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn_impl(table, key, None)
    }

    /// 删除记录并将快照归属到指定事务
    pub(crate) fn delete_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();
        // 与 update_with_txn_impl 对称：同 key 的并发 update/backfill_uids 必须串行化，
        // 否则 backfill_uids 可能在 engine.remove 的 index.remove 和 journal Remove
        // 之间插入新 offset，导致 index 残留新 offset、恢复后 key 复活。
        let _key_guard = self.lock_key_for_update(table, key);

        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        // Layer 5：先设 tombstone，确保任何并发 get_impl / update_impl 都能看到
        // （即使 record_cache 还没清理、或 backfill 已从 cache 读到旧值）。
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key);

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key);
        }
        Ok(())
    }
}
