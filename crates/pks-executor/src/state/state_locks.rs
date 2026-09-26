use super::*;
impl DsqpExecutor {
    /// 表锁等待超时。多表事务死锁防护：超时则 abort 返回 `Deadlock`。
    pub(crate) const TABLE_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// 取得某表的写锁 guard（显式事务：持久持有到 COMMIT/ROLLBACK；自动提交：语句级）。
    ///
    /// **重入处理**：若该事务已持此表写锁（见 `txn_write_guards`），返回 None 表示
    /// 调用方无需再持锁（已在事务范围内）。否则返回 `Some(guard)`，调用方对自动提交
    /// 场景让 guard 离开作用域即释放；显式事务场景应经 `store_write_guard` 持久化。
    pub fn acquire_write_lock(
        &self,
        table: &str,
        txn_id: Option<&str>,
    ) -> Result<Option<crate::table_lock::TableWriteGuard>, PksError> {
        // 重入检查：显式事务已持此表写锁则跳过
        if let Some(tid) = txn_id
            && self.holds_write_lock(tid, table)
        {
            return Ok(None);
        }
        let lock = self
            .table_locks
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(crate::table_lock::TxnTableLock::new()))
            .clone();
        let guard = lock
            .try_write_for(txn_id, Self::TABLE_LOCK_TIMEOUT)
            .map_err(|_| PksError::DatabaseError("timed out waiting for table write lock (possible deadlock)".into()))?;
        // 显式事务：持久持有到 commit/rollback
        if let Some(tid) = txn_id {
            self.store_write_guard(tid.to_string(), table.to_string(), guard);
            Ok(None)
        } else {
            // 自动提交：语句级，调用方持有 guard 到作用域结束
            Ok(Some(guard))
        }
    }

    /// 取得某表的读锁 guard（语句级，自跳过：本事务持写锁则返回 None 表示无需再锁）。
    pub(crate) fn acquire_read_lock(
        &self,
        table: &str,
        txn_id: Option<&str>,
    ) -> Result<Option<crate::table_lock::TableReadGuard>, PksError> {
        // 自跳过：本事务已持写锁，无需再取读锁（write-through 天然 read-your-writes）
        if let Some(tid) = txn_id
            && self.holds_write_lock(tid, table)
        {
            return Ok(None);
        }
        let lock = self
            .table_locks
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(crate::table_lock::TxnTableLock::new()))
            .clone();
        // BATCH10-🟡-2: try_read_for 参数顺序为 (Duration, Option<&str>)。
        // 在 OCC 工作集语义下，读锁恒成功（不阻塞），timeout 仅保留 API 对称性，
        // 不生效。详见 table_lock.rs try_read_for 文档。
        let guard = lock
            .try_read_for(Self::TABLE_LOCK_TIMEOUT, txn_id)
            .map_err(|_| PksError::DatabaseError("timed out waiting for table read lock (possible deadlock)".into()))?;
        Ok(Some(guard))
    }

    /// 该事务是否已持某表写锁（重入/自跳过判断）。
    pub(crate) fn holds_write_lock(&self, txn_id: &str, table: &str) -> bool {
        // 注：guard 仅持有 lock Arc 与 txn_id，无表名字段。改用通过 txn_write_guards
        // 的 guard 计数判断"是否持任意写锁"过于粗糙，故采用独立的 table→txn 标记。
        // 为避免重复记账，此处依赖 acquire 时既追加 guard 又维护 held_write_tables。
        self.held_write_tables_for(txn_id)
            .map(|tables| tables.contains(table))
            .unwrap_or(false)
    }

    /// 持久化写锁 guard 到事务范围（显式事务，commit/rollback 时由 release_* 释放）。
    pub(crate) fn store_write_guard(
        &self,
        txn_id: String,
        table: String,
        guard: crate::table_lock::TableWriteGuard,
    ) {
        let mut guards = self.txn_write_guards.lock();
        guards.entry(txn_id.clone()).or_default().push(guard);
        drop(guards);
        // 同时维护重入/自跳过标记
        self.mark_held_write_table(&txn_id, &table);
    }

    /// 释放某事务持有的所有表写锁（COMMIT/ROLLBACK 调用）。
    pub(crate) fn release_all_write_locks(&self, txn_id: &str) {
        let mut guards = self.txn_write_guards.lock();
        if let Some(vec) = guards.remove(txn_id) {
            drop(vec); // 逐个 guard drop 触发 release_write + notify
        }
        drop(guards);
        self.unmark_held_write_tables(txn_id);
    }

    /// 记录某事务已持某表写锁（与 store_write_guard 配合维护重入判断标记）。
    /// CR-2026-09-06-A5：expect(中毒) 改 into_inner 恢复——本临界区仅
    /// HashMap insert/remove，无不变量需修复；连锁 panic 会让事务子系统整体不可用。
    pub(crate) fn mark_held_write_table(&self, txn_id: &str, table: &str) {
        // 写锁表名记录复用 txn_write_guards 的旁路 HashMap：为避免在 guard 内塞表名，
        // 用独立的 held 集合。此处用 DashMap 风格的事务→表集合。
        let mut held = self
            .held_write_tables
            .write()
            .unwrap_or_else(|e| e.into_inner());
        held.entry(txn_id.to_string())
            .or_default()
            .insert(table.to_string());
    }

    /// 移除某事务的"已持写锁表"记录（COMMIT/ROLLBACK 调用，与 release 配合）。
    pub(crate) fn unmark_held_write_tables(&self, txn_id: &str) {
        let mut held = self
            .held_write_tables
            .write()
            .unwrap_or_else(|e| e.into_inner());
        held.remove(txn_id);
    }

    /// 查询某事务已持写锁的表集合（克隆）。
    pub(crate) fn held_write_tables_for(&self, txn_id: &str) -> Option<std::collections::HashSet<String>> {
        let held = self
            .held_write_tables
            .read()
            .unwrap_or_else(|e| e.into_inner());
        held.get(txn_id).cloned()
    }

    /// 读取某表当前版本号（缓存 fencing）。无记录视为 0。
    pub(crate) fn read_generation(&self, table: &str) -> u64 {
        self.table_generations
            .get(table)
            .map(|g| g.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// 推进某表版本号（DML apply 后调用），返回新版本。
    /// Phase 3c ②：对外暴露供 router DF fallback 写路径调用（DSQP 路径经
    /// dispatch_post 的写后失效，DF 路径绕过了它——不 bump 则写前预热的
    /// 同文 SELECT 命中陈旧缓存）。
    pub fn bump_generation(&self, table: &str) -> u64 {
        let g = self
            .table_generations
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .clone();
        g.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Phase 3c ② 完整版：DF 通道 DML 后完整失效（cache_manager + approx + generation）。
    /// 覆盖 DSQP 写后失效的三板斧——router DF fallback 路径绕过它，需手动调用。
    pub fn invalidate_table_external(&self, table: &str) {
        // exact cache
        self.cache_manager
            .invalidate_table(&self.cache_table_key(table));
        // approx cache
        #[cfg(feature = "approx-query")]
        {
            self.approx_cache.invalidate_table(table);
        }
        // fencing generation
        self.bump_generation(table);
    }
}
