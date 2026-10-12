/// Bitcask 后端删除操作模块
use pks_common::error::PksResult;
use crate::bitcask_backend::open::BitcaskBackend;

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
            ?
        {
            self.save_to_snapshot(table, key, &old_bytes, txn_id)?;
        }

        // Layer 5：先设 tombstone，确保任何并发 get_impl / update_impl 都能看到
        // （即使 record_cache 还没清理、或 backfill 已从 cache 读到旧值）。
        self.deleted_keys_evict_if_over(); // plan43 M3：墓碑写入前护栏（全局清，铁律）
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key);
        // plan64：墓碑带删除时刻（commit_ts）——AS OF 合并时基线行按此剔除
        // （deleted_ts ≤ ts ⇒ 该时点行已不存在）。insert 路径清墓碑时同步清。
        // next_ts bump：与行戳同轴（current_ts 不递增会让墓碑/行戳撞值）。
        let del_ts = self.next_commit_ts();
        self.deleted_stamps
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, del_ts);

        self.engine
            .remove(table, &key_bytes)
            ?;
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key);
        }
        Ok(())
    }
}

impl BitcaskBackend {
    /// wire_compare v11.8：按 key 失效 backend 层读缓存与墓碑登记。
    ///
    /// 供 PaxBackend rotate 清理（spawn_hot_region_cleanup → engine.remove_if_ptr）
    /// 后调用：engine 层删 journal/索引，但本层 `record_cache` 与 `deleted_keys`
    /// tombstone 若不失效，trait 层 `get` 仍命中旧条目——调用方（pax update
    /// shell 的热区守卫）误判行存在，随后 bitcask `update_with_txn_impl` 的
    /// engine.get 判 None → 造「全 Null+单列」残行（v11.7 探针实锤）。
    pub fn invalidate_cached_row(&self, table: &str, key: i64) {
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&key);
    }
}
