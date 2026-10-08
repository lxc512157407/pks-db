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
        self.acquire_write_lock_impl(table, txn_id, None)
    }

    /// plan53 §2.2 快车道接线（2026-10-08）：带**本语句写集 key 集**的锁获取。
    ///
    /// `keys` 传本语句将写入的 PK 集合（insert=新行 PK；update/delete=WHERE
    /// 命中 key 集由调用方持锁前预扫描；upsert=data 主键 ∪ 命中行 key）。
    /// **空切片 = 写集未知**（提取失败，如 arrow 载荷/任一行 PK 缺失/AUTO_ID
    /// 分配路径）——与旧调用面同等保守排队，绝不误上快车道（空集与任何集
    /// disjoint 恒真，过滤见 `try_write_for_keys`）。锁层与全部现持有者的
    /// key 集做交集仲裁，全无交集 → 并行获取（同表不同 key 不再排队）。
    /// **与隔离级正交**：快车道只影响排队粒度，提交校验强度由隔离级分级
    /// （plan61 P1.1）独立控制，两者互不触碰。注意：快车道命中后本事务
    /// guard 的 key 集只登记本语句的——**同事务后续语句再写新 key 时，
    /// 重入检查短路（已持锁），不会重复仲裁**；跨语句的 key 集累积放宽属
    /// 后续演进（当前每事务首条写语句的 key 集即该表准入集合，保守但无
    /// 正确性风险——OCC 提交校验兜底）。
    pub fn acquire_write_lock_keys(
        &self,
        table: &str,
        txn_id: Option<&str>,
        keys: &[i64],
    ) -> Result<Option<crate::table_lock::TableWriteGuard>, PksError> {
        self.acquire_write_lock_impl(table, txn_id, Some(keys))
    }

    fn acquire_write_lock_impl(
        &self,
        table: &str,
        txn_id: Option<&str>,
        keys: Option<&[i64]>,
    ) -> Result<Option<crate::table_lock::TableWriteGuard>, PksError> {
        // 重入检查：显式事务已持此表写锁则跳过，但**新 key 须过累积仲裁**
        // （plan53 §2.2 收尾，2026-10-08）：同事务后续语句的写集此前经重入
        // 短路不仲裁（首条语句 key 集=准入集合），与并行快车道持有者撞同
        // key 时 PK 唯一性检查双双漏检。现把新 key 并入登记集（与全部其他
        // 持有者重仲裁，冲突则等其释放/超时）。空 key 集=未知写集不扩展
        // （残余由提交时 OCC 校验兜底，见 extend_write_keys 语义）。
        if let Some(tid) = txn_id
            && self.holds_write_lock(tid, table)
        {
            if let Some(ks) = keys.filter(|k| !k.is_empty()) {
                let lock = self
                    .table_locks
                    .get(table)
                    .map(|r| r.value().clone())
                    .ok_or_else(|| PksError::Internal("held write lock vanished".into()))?;
                lock.extend_write_keys(tid, ks, Self::TABLE_LOCK_TIMEOUT)
                    .map_err(|_| {
                        PksError::DatabaseError(
                            "timed out extending write key set (key conflict with a concurrent fastlane writer; retry)".into(),
                        )
                    })?;
            }
            return Ok(None);
        }
        // plan61 P1.1 死锁检测：显式事务在阻塞前登记 wait-for 边（ waiter→table）
        // 并做环检测——A 等 T（B 持）且 B 等 U（A 持）即死锁，立即 Deadlock
        // 错误返回，不等 5s 超时。自动提交（txn None）无等待身份不登记。
        let edge_guard = txn_id.map(|tid| {
            self.wait_for.insert(tid.to_string(), table.to_string());
            tid.to_string()
        });
        if let Some(ref tid) = edge_guard
            && let Some(cycle) = self.check_wait_cycle(tid)
        {
            self.wait_for.remove(tid);
            return Err(PksError::TransactionError(format!(
                "deadlock detected: {cycle}"
            )));
        }
        let lock = self
            .table_locks
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(crate::table_lock::TxnTableLock::new()))
            .clone();
        let guard = lock
            .try_write_for_keys(txn_id, Self::TABLE_LOCK_TIMEOUT, keys)
            .map_err(|_| PksError::DatabaseError("timed out waiting for table write lock (possible deadlock)".into()))?;
        // 拿到锁（或失败返回）后摘除等待边——此刻已非等待者
        if let Some(tid) = edge_guard {
            self.wait_for.remove(&tid);
        }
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

    /// plan61 P1.1：表 → 当前写锁持有者（反转 held_write_tables）。
    /// 无持有者（锁空闲）返回 None。活跃事务数小，线性扫可忍。
    pub(crate) fn write_lock_holder_of(&self, table: &str) -> Option<String> {
        let held = self
            .held_write_tables
            .read()
            .unwrap_or_else(|e| e.into_inner());
        held.iter()
            .find(|(_, tables)| tables.contains(table))
            .map(|(txn, _)| txn.clone())
    }

    /// plan61 P1.1：wait-for 环检测。`waiter` 正要申请 `table`（其 wait_for 边
    /// 已登记）——沿 holder 链走：holder 若也在等别的表，递归下钻；
    /// 走到 `waiter` 自身 = 环（死锁）。返回 Some(环路径描述) 供错误消息。
    ///
    /// 有界迭代（上限 = 活跃事务数）防边表病态时空转；无环返回 None。
    pub(crate) fn check_wait_cycle(&self, waiter: &str) -> Option<String> {
        let mut path: Vec<String> = vec![waiter.to_string()];
        let mut cursor = waiter.to_string();
        // 上限：当前 wait_for 边数 + 2（环长 ≤ 边数；+2 容让并发插入）
        let max_steps = self.wait_for.len() + 2;
        for _ in 0..max_steps {
            // cursor 在等哪张表？
            let table = self.wait_for.get(&cursor).map(|v| v.clone())?;
            // 那张表被谁持着？
            let holder = self.write_lock_holder_of(&table)?;
            if holder == waiter {
                // holder 链条回到起点 ⇒ 环闭合
                path.push(format!("{holder}(holds {table})"));
                return Some(path.join(" -> "));
            }
            // holder 尚不在等待中（不在 wait_for）⇒ 链断，无环
            if !self.wait_for.contains_key(&holder) {
                return None;
            }
            path.push(format!("{holder}(holds {table})"));
            cursor = holder;
        }
        None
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
    /// 读取某表当前版本号（缓存 fencing）。无记录视为 0。
    /// pub：engine 层 DDL 收尾（finish_metadata_alter 等）bump 后，集成测试
    /// 需直读凭据验证 DDL↔generation 契约（plan53 §2.1 前置坑回归，2026-10-08）。
    pub fn read_generation(&self, table: &str) -> u64 {
        self.table_generations
            .get(table)
            .map(|g| g.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// plan53 §2.1 乐观验证（2026-10-08）：在存储读**之前**采样并登记本表
    /// 读访问 generation（显式事务工作集）。返回采样值。
    /// 时序硬约束：采样必须先于存储读——读后采样会把读窗口内落地的并发
    /// 提交算进"未变"，快路径漏检；先采样则任何读窗口内提交都推进
    /// generation ⇒ 落入逐键回落 ⇒ 仍被检出。
    pub(crate) fn note_table_read(&self, txn_id: &str, table: &str) -> u64 {
        let generation = self.read_generation(table);
        let mut ws_guard = self.txn_workspace.lock();
        let ws = ws_guard.entry(txn_id.to_string()).or_default();
        ws.table_mut(table).note_read_generation(generation);
        generation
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
