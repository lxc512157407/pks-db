/// Bitcask 后端更新操作的辅助方法
///
/// 从 update.rs 提取的事务快照保存、二进制行组装等内部辅助方法，
/// 控制文件长度（铁律 2）。
use pks_common::error::{PksError, PksResult};
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use smallvec::SmallVec;

impl BitcaskBackend {
    /// 保存旧值快照到指定事务，用于 rollback 时还原旧值。
    ///
    /// **A75 修复**：txn_id=None 表示 autocommit（非显式事务的写操作），
    /// 此类写入立即持久化，不属于任何活跃事务——**不得写入任何事务的快照**。
    /// 修复前：None → 写入所有活跃事务，导致无关事务 rollback 时误回滚 autocommit 写入（脏回滚）。
    /// 修复后：None → 直接返回，不污染任何事务快照。只有显式 txn_id 的写入才可回滚。
    ///
    /// BATCH14-⚪-4.2: 审计报告认为内存 snapshot 与 txn_journal 双重存储存在同步风险。
    /// 经源码核验：这是 ARIES WAL 的标准设计（内存页 + 日志双份），同步由调用方保证：
    /// - save_to_snapshot 先写内存 snapshot，再 append_undo 到 journal（同函数内顺序执行）
    /// - 若 append_undo 失败，函数返回 Err，本次写操作 abort，不会出现"内存有、WAL 无"
    /// - 若 crash 发生在两者之间，engine 数据未写入（insert 在 save 之后），重启无影响
    ///
    /// 结论：当前设计正确，无需额外同步机制。
    pub(crate) fn save_to_snapshot(
        &self,
        table: &str,
        key: i64,
        old_bytes: &[u8],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // A75: autocommit 写入不属于任何事务，跳过快照保存。
        let target_id = match txn_id {
            Some(id) => id,
            None => return Ok(()),
        };

        let snapshot_key = format!("{}\x00{}", table, key);

        // 快路径：目标事务不存在或非活跃时直接返回
        {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("failed to acquire transaction read lock".into()))?;
            let Some(txn) = txns.get(target_id) else {
                return Ok(());
            };
            if txn.status != pks_common::backend_utils::TransactionStatus::Active {
                return Ok(());
            }
            // 已有快照则跳过（dedup）
            if txn.snapshot.contains_key(&snapshot_key) {
                return Ok(());
            }
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?;

        // Phase 4：同时把旧值镜像到持久化撤销日志，使崩溃后可还原（与内存 snapshot
        // 同步，保持单一真相源：内存 snapshot 用于运行期 rollback，journal 用于崩溃恢复）。
        // 注意：append_undo 内部会 persist（落盘在 engine.insert 之前），保证
        // 「undo 先于数据」的 WAL 顺序。若 persist 失败，必须中止本次写（Err 传播）。
        let mut journal = self.txn_journal.lock().ok();

        if let Some(txn) = txns.get_mut(target_id)
            && txn.status == pks_common::backend_utils::TransactionStatus::Active
            && !txn.snapshot.contains_key(&snapshot_key)
        {
            txn.snapshot
                .insert(snapshot_key.clone(), old_bytes.to_vec());
            // 镜像到持久化 journal 并立即落盘
            if let Some(ref mut j) = journal {
                j.append_undo(target_id, snapshot_key.clone(), old_bytes.to_vec())
                    .map_err(PksError::Io)?;
            }
        }
        Ok(())
    }

    /// A76: 为事务保存插入记录快照（rollback 时删除该行）
    ///
    /// snapshot_key 格式 `insert:{table}\x00{key}`，old_bytes 为空。
    ///
    /// **A75 修复**：txn_id=None 表示 autocommit，不写入任何事务快照（同 save_to_snapshot）。
    pub(crate) fn save_insert_to_snapshot(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // A75: autocommit 写入不属于任何事务，跳过快照保存。
        let target_id = match txn_id {
            Some(id) => id,
            None => return Ok(()),
        };

        let snapshot_key = format!("insert:{}\x00{}", table, key);

        // 快路径：目标事务不存在或已有快照时直接返回
        {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("failed to acquire transaction read lock".into()))?;
            let Some(txn) = txns.get(target_id) else {
                return Ok(());
            };
            if txn.status != pks_common::backend_utils::TransactionStatus::Active {
                return Ok(());
            }
            if txn.snapshot.contains_key(&snapshot_key) {
                return Ok(());
            }
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("failed to acquire transaction lock".into()))?;

        // Phase 4：镜像 insert undo 到持久化日志（old_bytes 为空，崩溃恢复时 engine.remove）
        // append_undo 立即 persist，落盘先于 engine.insert（调用方在 insert 前调用本方法）。
        let mut journal = self.txn_journal.lock().ok();

        if let Some(txn) = txns.get_mut(target_id)
            && txn.status == pks_common::backend_utils::TransactionStatus::Active
            && !txn.snapshot.contains_key(&snapshot_key)
        {
            txn.snapshot.insert(snapshot_key.clone(), Vec::new());
            if let Some(ref mut j) = journal {
                j.append_undo(target_id, snapshot_key.clone(), Vec::new())
                    .map_err(PksError::Io)?;
            }
        }
        Ok(())
    }

    /// 组装二进制更新后的 Row 并序列化为可比较的密封字节
    ///
    /// 从 old_bytes 反序列化（或建空 Row），按字段顺序应用 updates，
    /// 返回 (row, sealed_bytes)。sealed_bytes 用于与新值做相等比较。
    /// 16-🟠-3: per-key 分片锁，保证 Read-Modify-Write 原子性。
    ///
    /// 此前仅 `update_atomic_with_txn_impl`（$inc 等算子更新）持 per-key 锁，
    /// 普通的 `update_with_txn_impl` / `update_binary_with_txn_impl` 不持锁。
    /// 这导致并发对同一 (table, key) 的普通 update 也会丢失更新：
    ///   线程A: get(k) → [v=1] → set(x=2) → insert
    ///   线程B: get(k) → [v=1] → set(y=3) → insert   ← 覆盖 A 的 x=2
    /// 抽成公共 helper，三个 update 路径统一调用，消除 RMW 竞态。
    ///
    /// 锁键格式 `"table\0key"`，与 atomic 路径一致；hash 到固定 2^16 分片，
    /// 固定内存开销。返回的 guard 在调用方持有至 RMW 完成（insert 之后）。
    pub(crate) fn lock_key_for_update(
        &self,
        table: &str,
        key: i64,
    ) -> parking_lot::MutexGuard<'_, ()> {
        let lock_key = format!("{}\0{}", table, key);
        let shard = (crate::bitcask::index::hash_key(lock_key.as_bytes()) as usize)
            % super::open::KEY_LOCK_SHARDS;
        self.key_locks[shard].lock()
    }

    pub(crate) fn assemble_binary_row(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
        old_bytes: &Option<Vec<u8>>,
    ) -> PksResult<(Row, Vec<u8>)> {
        let field_names = self.cached_field_names(table);
        let mut row = if let Some(bytes) = old_bytes {
            deserialize_row_with_graph(bytes, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: field_names.clone(),
                    values: SmallVec::new(),
                    system_values: std::collections::HashMap::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 按索引写入 values 会越界 panic。
            let values = field_names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: field_names.clone(),
                values,
                system_values: std::collections::HashMap::new(),
            }
        };

        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                row.set(&field_names[i], val.clone());
            }
        }

        row.key = key;
        // plan64：update 落盘行打戳（覆盖旧行 = 新版本，戳换新）
        let plain = self.serialize_row_stamped(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        Ok((row, data))
    }
}
