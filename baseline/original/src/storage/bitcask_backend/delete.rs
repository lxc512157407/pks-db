/// Bitcask 后端删除操作模块
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;

impl BitcaskBackend {
    /// 删除记录实现
    pub(crate) fn delete_impl(&self, table: &str, key: i64) -> PksResult<()> {
        let txn_id = self.current_active_txn_id();
        self.delete_with_txn_impl(table, key, txn_id.as_deref())
    }

    /// 删除记录并将快照归属到指定事务
    pub(crate) fn delete_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();

        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key);
        }
        Ok(())
    }
}
