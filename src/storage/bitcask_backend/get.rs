/// Bitcask 后端查询操作模块
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_with_graph;
use crate::storage::core::StorageCore;
use crate::storage::pks_backend::Row;
use std::sync::Arc;

impl BitcaskBackend {
    /// 获取记录实现。
    ///
    /// 事务快照只用于 rollback 恢复，不覆盖当前实例的 read-your-writes 可见性。
    pub(crate) fn get_impl(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let key_bytes = key.to_le_bytes();

        // Layer 5 缓存更新：优先检查 deleted_keys tombstone，避免 stale record_cache
        // 或并发 backfill_uids 在 delete 后复活已删 key。
        if let Some(deleted) = self.deleted_keys.read().get(table) {
            if deleted.contains(&key) {
                return Ok(None);
            }
        }

        if let Some(table_cache) = self.record_cache.read().get(table) {
            if let Some(row) = table_cache.get(&key) {
                return Ok(Some(row.clone()));
            }
        }

        let bytes = match self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(b) => b,
            None => return Ok(None),
        };

        let bytes = self.open_value_bytes(&bytes)?;
        let row = deserialize_row_with_graph(&bytes, table, &self.entity_graph_arc());
        if let Some(row) = row {
            self.record_cache
                .write()
                .entry(table.to_string())
                .or_default()
                .insert(key, Arc::new(row.clone()));
            Ok(Some(Arc::new(row)))
        } else {
            Ok(None)
        }
    }

    /// 获取原始二进制数据实现
    pub(crate) fn get_raw_impl(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let key_bytes = key.to_le_bytes();
        match self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(b) => Ok(Some(Arc::new(self.open_value_bytes(&b)?))),
            None => Ok(None),
        }
    }
}
