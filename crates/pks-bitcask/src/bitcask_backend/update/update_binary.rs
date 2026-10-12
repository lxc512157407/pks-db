//! 二进制行更新（自 update/mod.rs impl 块 1:1 下沉）。

use pks_common::error::PksResult;
use pks_common::value::CompactValue;
use std::sync::Arc;

use crate::bitcask_backend::open::BitcaskBackend;

impl BitcaskBackend {

    /// 二进制更新记录
    pub(crate) fn update_binary_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> PksResult<()> {
        self.update_binary_with_txn_impl(table, key, updates, None)
    }

    /// 二进制更新记录并将快照归属到指定事务
    pub(crate) fn update_binary_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        // 16-🟠-3: per-key 锁，保证 RMW 原子性（与 atomic 路径一致）。
        let _key_guard = self.lock_key_for_update(table, key);
        let key_bytes = key.to_le_bytes();

        // Layer 5：检查 deleted_keys tombstone，避免复活已删除的 key
        if let Some(deleted) = self.deleted_keys.read().get(table)
            && deleted.contains(&key)
        {
            return Ok(());
        }

        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        let (row, mut data) = self.assemble_binary_row(table, key, updates, &old_bytes)?;

        // 新旧值相同则跳过 WAL 空更新（Plan 3 S3.2：禁止无意义的 WAL 写入）
        // BATCH14-🟡-5 排除备注：save_to_snapshot 在 insert 之前已调用（第 233-235 行），
        // snapshot 已记录旧值。no-op 仅跳过 engine.insert，不影响 rollback 能力。
        // 副作用：record_cache 不更新（仍保留旧 Row），但 get() 会从 engine 读取新值，
        // 下次 scan/update 会刷新缓存。对 autocommit 无影响；对显式事务，
        // 同一 key 再次 update 时 save_to_snapshot 已存在旧值，不会覆盖。
        // plan64：值比较前剥掉两侧行戳（新行必带新戳，整行比较恒不等——
        // noop 短路会失效，实测实锤：update_binary_noop_skip 0≠1）。
        let values_equal = match &old_bytes {
            Some(old) => {
                let mut old_plain = self.open_value_bytes_for_compare(old);
                let mut new_plain = data.clone();
                crate::bitcask_backend::serialize::strip_commit_stamp(&mut old_plain);
                crate::bitcask_backend::serialize::strip_commit_stamp(&mut new_plain);
                old_plain == new_plain
            }
            None => false,
        };
        if values_equal {
            self.noop_skip_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            ?;

        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        // Layer 5：update 覆盖旧值时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&key);
        Ok(())
    }
}
