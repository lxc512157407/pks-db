//! admin 域方法体（自 backend_impl.rs 抽壳下沉，方法体 1:1）。

//! StorageBackend trait 实现
//!
//! 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
//! 以满足单文件不超过 300 行的架构约束。
//! 辅助函数和部分方法体已拆至 backend_helpers.rs。

use super::super::backend_helpers::{apply_atomic_column_update, compact_values_to_map};
use super::super::*;
use pks_common::backend_utils::Transaction;
use pks_common::entity::EntityDef;
use pks_common::error::PksError;
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl PaxBackend {
    pub(crate) fn get_raw__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        // 先查 bitcask 热区
        if let Some(v) =
            pks_common::storage_backend::StorageBackend::get_raw(&self.bitcask, table, key)?
        {
            // ref+TTL: touch 学习率（EWMA 频率更新 + TTL 刷新）
            self.hot_region.touch(table, key);
            self.touch_heat(table);
            return Ok(Some(v));
        }

        // miss 查 pax 列存（点查路径：evicted 块先 force 回提，同 get）
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        if let Some(row) = t.get_with_promote(key) {
            // A6: 冷→热自动提升——读到的冷区数据注册到热区
            self.hot_region.register(table, key);
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                pks_common::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            return Ok(Some(Arc::new(buf)));
        }
        Ok(None)
    }

    pub(crate) fn list_tables__shell(&self) -> PksResult<Vec<String>> {
        Ok(self.tables.iter().map(|e| e.key().clone()).collect())
    }

    pub(crate) fn flush__shell(&self) -> PksResult<()> {
        for entry in self.tables.iter() {
            let mut t = entry.value().lock();
            t.flush_buffer();
            t.flush_buffer_compact();
        }
        Ok(())
    }

    pub(crate) fn begin__shell(&self, txn_id: &str) -> PksResult<Transaction> {
        let begin_ts = self.timestamp_oracle.begin();
        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: pks_common::backend_utils::TransactionStatus::Active,
            snapshot: HashMap::new(),
            begin_ts,
            commit_ts: None,
            // plan61 P1.1：storage 层事务默认 RR（executor OCC 校验无条件
            // 生效的历史语义保持；executor 侧按 SET TRANSACTION 覆写）。
            isolation_level: pks_common::backend_utils::IsolationLevel::default(),
        };
        self.transactions
            .write()
            .insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    pub(crate) fn commit__shell(&self, txn_id: &str) -> PksResult<()> {
        // W7: 分配 commit_ts 并从活跃集合移除
        if let Some(txn) = self.transactions.write().get(txn_id) {
            self.timestamp_oracle.commit(txn.begin_ts);
        }
        self.transactions.write().remove(txn_id);
        Ok(())
    }

    /// plan61 P1.1：覆写已开始事务的隔离级别（SET TRANSACTION 在事务内
    /// 声明的落点——PG 语义：事务内 SET 影响本事务后续语句）。
    /// 事务不存在 = 静默 Ok（executor 侧权威存储 default_isolation_level；
    /// storage 记录仅诊断/快照语义用，非权威判据）。
    pub fn set_txn_isolation(
        &self,
        txn_id: &str,
        level: pks_common::backend_utils::IsolationLevel,
    ) -> PksResult<()> {
        if let Some(mut txn) = self.transactions.write().get_mut(txn_id) {
            txn.isolation_level = level;
        }
        Ok(())
    }

    pub(crate) fn rollback__shell(&self, txn_id: &str) -> PksResult<()> {
        self.do_rollback(txn_id)
    }

    pub(crate) fn pitr_scan_as_of__shell(
        &self,
        table: &str,
        as_of_lsn: u64,
    ) -> PksResult<Vec<Row>> {
        use crate::wal::reader::WalReader;
        use crate::wal::types::WalOpType;

        if !self.wal_is_enabled() {
            return Err(PksError::Internal(
                "WAL not enabled, PITR AS OF unavailable (use PaxBackend::new_with_wal)".into(),
            ));
        }
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() {
            // WAL 已启用但文件尚未创建（空库）：回放结果为空
            return Ok(Vec::new());
        }

        let reader = WalReader::open(&wal_path)
            .map_err(|e| PksError::Internal(format!("PITR: open WAL failed: {e}")))?;

        // key → (values, 该值的 LSN)，用 HashMap 记录"LSN 序"最后一次写入的状态
        // CR-2026-09-06-D3：值附带 LSN——同 key 多次写时以 LSN 比较（而非物理
        // 文件序）决定谁胜出。WAL 物理序可能因 GroupCommitWal 的分配/发送交错
        // 出现相邻倒置，AS OF 语义的时间轴是 LSN，不是文件偏移。
        let mut state: HashMap<i64, (HashMap<String, Value>, u64)> = HashMap::new();

        for entry in reader {
            let entry = match entry {
                Ok(e) => e,
                // 尾部撕裂帧（WAL 未完整 fsync）→ 停止回放，返回已重建状态
                Err(_) => break,
            };
            // CR-2026-09-06-D1：不再假设 WAL 物理序 = LSN 单调序。
            // GroupCommitWal::write 的 LSN 分配（fetch_add）与 channel send 之间
            // 存在交错窗口：并发写下 channel 接收序可能为 [lsn=2, lsn=1]。
            // 原实现 `lsn > as_of → break` 会在 lsn=2 处提前终止，漏掉后续
            // 物理位置更靠后的 lsn=1。改为 continue（扫描全文件，逐条过滤），
            // 正确性优先——PITR 非热路径，全扫描成本可接受。
            if entry.lsn.0 > as_of_lsn {
                continue; // AS OF 语义：只回放 lsn <= as_of 的记录
            }
            if entry.table != table {
                continue;
            }
            match entry.op_type {
                WalOpType::Insert | WalOpType::Update => {
                    // PaxWalEntry::decode 还原 Insert/Update 的字段 HashMap
                    if let Ok(pax) = PaxWalEntry::decode(&entry.data) {
                        match pax.op {
                            PaxWalOp::Insert(map) | PaxWalOp::Update(map) => {
                                // D3：仅当本条 LSN 比 key 现值的 LSN 新才覆盖
                                // （物理序倒置时旧 LSN 不得覆盖新 LSN）
                                let is_newer = state
                                    .get(&entry.key)
                                    .map(|(_, old_lsn)| entry.lsn.0 > *old_lsn)
                                    .unwrap_or(true);
                                if is_newer {
                                    state.insert(entry.key, (map, entry.lsn.0));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                WalOpType::Delete => {
                    // Delete 也按 LSN 序生效：更旧的 Delete 不得删除更新的写
                    let is_newer = state
                        .get(&entry.key)
                        .map(|(_, old_lsn)| entry.lsn.0 > *old_lsn)
                        .unwrap_or(true);
                    if is_newer {
                        state.remove(&entry.key);
                    }
                }
                _ => {} // Begin/Commit/DDL/ACL 不影响表数据
            }
        }

        // 收集所有出现过的字段名（用于 Row::from_hashmap 的 field_names 参数）
        let field_set: Vec<String> = state
            .values()
            .flat_map(|(m, _)| m.keys().cloned())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let rows = state
            .into_iter()
            .map(|(key, (map, _))| Row::from_hashmap(key, map, &field_set))
            .collect();
        Ok(rows)
    }

    pub(crate) fn set_region_size_mb__shell(&self, mb: u64) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_region_size_mb(&self.bitcask, mb)
    }

    pub(crate) fn get_region_size_mb__shell(&self) -> u64 {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_region_size_mb(&self.bitcask)
    }

    pub(crate) fn set_flush_interval_ms__shell(&self, ms: u64) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_flush_interval_ms(&self.bitcask, ms)
    }

    pub(crate) fn get_flush_interval_ms__shell(&self) -> u64 {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_flush_interval_ms(&self.bitcask)
    }

    pub(crate) fn set_gc_threshold__shell(&self, threshold: usize) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_gc_threshold(&self.bitcask, threshold)
    }

    pub(crate) fn get_gc_threshold__shell(&self) -> usize {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_gc_threshold(&self.bitcask)
    }

    pub(crate) fn set_encryption__shell(&self, enable: bool, provider_name: &str) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_encryption(&self.bitcask, enable, provider_name)
    }

    pub(crate) fn get_encryption_enabled__shell(&self) -> bool {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_encryption_enabled(&self.bitcask)
    }

    pub(crate) fn get_crypto_provider__shell(&self) -> String {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_crypto_provider(&self.bitcask)
    }

    pub(crate) fn set_compression__shell(&self, enable: bool) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_compression(&self.bitcask, enable)
    }

    pub(crate) fn get_compression_enabled__shell(&self) -> bool {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_compression_enabled(&self.bitcask)
    }
}
