/// Bitcask 后端查询操作模块
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row;
use crate::storage::pks_backend::Row;
use std::sync::Arc;

impl BitcaskBackend {
    /// 获取记录实现（A63: 支持事务隔离 - 优先返回活跃事务快照中的旧值）
    pub(crate) fn get_impl(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let key_bytes = key.to_le_bytes();

        // A63: 事务隔离 - 如果有活跃事务修改了该 key，返回快照中的旧值
        if let Some(snapshot_bytes) = self.get_snapshot_for_key(table, key) {
            let bytes = self.open_value_bytes(&snapshot_bytes)?;
            if let Some(row) = deserialize_row(&bytes, table) {
                return Ok(Some(Arc::new(row)));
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
        let row = deserialize_row(&bytes, table);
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
