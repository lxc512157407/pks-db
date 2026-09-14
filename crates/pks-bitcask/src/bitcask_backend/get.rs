/// Bitcask 后端查询操作模块
use pks_common::error::PksResult;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;
use pks_common::value::Row;
use std::sync::Arc;

impl BitcaskBackend {
    /// 获取记录实现。
    ///
    /// 事务快照只用于 rollback 恢复，不覆盖当前实例的 read-your-writes 可见性。
    pub(crate) fn get_impl(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let key_bytes = key.to_le_bytes();

        // Layer 5 缓存更新：优先检查 deleted_keys tombstone，避免 stale record_cache
        // 或并发 backfill_uids 在 delete 后复活已删 key。
        if let Some(deleted) = self.deleted_keys.read().get(table)
            && deleted.contains(&key)
        {
            return Ok(None);
        }

        if let Some(table_cache) = self.record_cache.read().get(table)
            && let Some(row) = table_cache.get(&key)
        {
            return Ok(Some(row.clone()));
        }

        let bytes = match self.engine.get(table, &key_bytes) {
            Ok(Some(b)) => b,
            // namespace 尚不存在 = 表从未写入/建表 → 无行可取，语义为 Ok(None)。
            // 否则"显式主键首行插入"的前置查重（ensure_pk_unique）会在
            // insert_many_with_txn 的 ensure_namespace 之前点查，误报
            // NamespaceNotFound 拒绝合法插入。
            Err(crate::bitcask::engine::EngineError::NamespaceNotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(None) => return Ok(None),
        };

        let bytes = self.open_value_bytes(&bytes)?;
        let row = deserialize_row_with_graph(&bytes, table, &self.entity_graph_arc());
        if let Some(row) = row {
            // plan43 M3（2026-09-12 重设计）：超限时拒绝准入，零清理成本
            if self.record_cache_admit() {
                self.record_cache
                    .write()
                    .entry(table.to_string())
                    .or_default()
                    .insert(key, Arc::new(row.clone()));
            }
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
            ?
        {
            Some(b) => Ok(Some(Arc::new(self.open_value_bytes(&b)?))),
            None => Ok(None),
        }
    }
}
