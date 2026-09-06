//! 事务模块 - 负责处理 Begin, Commit, Rollback 操作
//!
//! 职责：
//! 1. 管理事务生命周期
//! 2. 保证数据一致性（ACID）
//!
//! 事务模式：
//! - 简单事务：begin → 操作 → commit/rollback
//! - 批量事务：通过 DSQP 协议的 transaction 字段

use super::DsqpExecutor;
use super::TXN_TTL_SECS;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 开始事务
    ///
    /// # 参数
    /// - `req`: 包含可选的 transaction_id
    ///
    /// # 返回
    /// - 事务 ID 和状态
    pub fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取或生成事务 ID
        // M7 修复：忽略客户端传入的 transaction_id，始终由服务端生成，防止伪造
        let txn_id = {
            let id = self.next_txn_id();
            format!("txn_{}", id)
        };

        // 2. 调用存储后端开始事务
        self.storage.begin(&txn_id)?;

        // L8 修复：记录事务开始时间，用于 commit/rollback 时 TTL 检查
        // B76: 锁失败必须传播错误，否则 TTL 僵尸检测失效
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("failed to acquire transaction timetable lock (begin): {}", e))
            })?
            .insert(txn_id.clone(), std::time::Instant::now());

        tracing::info!(txn_id = %txn_id, table = %req.table, "transaction started (A63, L8 TTL={}s)", TXN_TTL_SECS);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
                ("ttl_seconds".into(), json!(TXN_TTL_SECS)),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 提交事务
    ///
    /// # 参数
    /// - `req`: 包含 transaction_id
    ///
    /// # 返回
    /// - 提交状态
    pub fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取事务 ID
        // Bug修复：使用 req.transaction_id() 统一入口（支持 via 和 data 两种来源）。
        // 修复前只查 data，忽略 via，导致通过 via 传 transaction_id 的调用方被误拒。
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| PksError::ValidationError("transaction_id must not be empty".into()))?;

        // L8 修复：TTL 检查 — 僵尸事务拒绝 commit，避免长时间持有快照
        self.check_txn_ttl(txn_id)?;

        // 未知事务拒绝：begin 才会在 txn_start_times 注册；此前未知 id 静默
        // 无操作成功——协议面语义错误（调用方无从得知事务根本不存在）
        if !self
            .txn_start_times()
            .read()
            .map_err(|e| {
                PksError::TransactionError(format!(
                    "failed to acquire transaction timetable lock (commit): {}",
                    e
                ))
            })?
            .contains_key(txn_id)
        {
            return Err(PksError::TransactionError(format!(
                "unknown transaction: {} (not begun or already finalized)",
                txn_id
            )));
        }

        // 【统一钩子体系】③ COMMIT 刷盘前重过闸门（P0 修复 扫描 #3，TOCTOU）：
        // 事务内每条语句在 dispatch 入口过了闸门，但那是**缓冲时刻**的授权；
        // COMMIT 刷盘可能晚数秒，期间角色可能被 revoke / RLS 策略可能变更。
        // 合规审计要求数据变更归因到**落盘时刻仍有效**的授权——此处按
        // workspace 的 pending 写入（真实行主键）整批重过一次闸门。
        // 关键：peek 不取走 workspace（拒绝时事务仍活跃，用户可 ROLLBACK 或
        // 等 DBA 恢复权限后再 COMMIT，不丢缓冲数据）。
        if let Some(workspace) = self.peek_workspace(txn_id) {
            self.gate_workspace_writes(&workspace)?;
        }

        // OCC 工作集刷盘：取出 pending 逐条写存储 + 更新索引，走现有 txn_journal 安全机制。
        // 断电安全：逐条写时每条同步记 txn_journal undo 快照；部分写入断电后
        // recover_pending_txns 回滚；全部写完 + storage.commit 后记 Commit 帧。
        if let Some(workspace) = self.take_workspace(txn_id) {
            // OCC 读集校验（first-committer-wins）：读集∩写集 的 key 若被
            // 并发事务在"读快照之后、COMMIT 之前"修改过，本事务基于过期快照
            // 计算写值 → 提交即覆盖对方成果（丢失更新）。此前引擎只校验
            // 写写互斥（2PL 表级锁），未做读集校验 → tpcc 守恒律违例暴露。
            //
            // 冲突路径必须**完整 abort 清理**（与 execute_rollback 对称）：
            // 释放表写锁 + 清 TTL 时间表 + 失效结果缓存。提前裸返回会泄漏
            // 表写锁 → 后续所有需要该表锁的事务卡到 TABLE_LOCK_TIMEOUT，
            // 高冲突负载下表现为全局挂死（tpcc 4 线程实测死锁）。
            if let Err(occ_err) = self.validate_occ_read_set(txn_id, &workspace) {
                self.storage.rollback(txn_id)?;
                self.release_all_write_locks(txn_id);
                for table in workspace.tables.keys() {
                    self.cache_manager
                        .invalidate_table(&self.cache_table_key(table));
                    self.bump_generation(table);
                }
                self.txn_start_times()
                    .write()
                    .map_err(|e| {
                        PksError::TransactionError(format!(
                            "failed to acquire transaction timetable lock (occ-abort): {}",
                            e
                        ))
                    })?
                    .remove(txn_id);
                tracing::warn!(txn_id = %txn_id, error = %occ_err, "OCC conflict: transaction auto-aborted (first-committer-wins)");
                return Err(occ_err);
            }
            self.flush_workspace_to_storage(txn_id, workspace)?;
        }

        // 2. 调用存储后端提交事务
        self.storage.commit(txn_id)?;

        // Phase 3 表级 2PL：释放该事务持有的所有表写锁（commit 后写入对外可见，
        // 之前持锁期间阻塞的 SELECT 此时可读到 committed 数据）。
        self.release_all_write_locks(txn_id);

        // L8: 提交后清理开始时间
        // B76: 锁失败必须传播错误，避免僵尸时间残留污染后续 TTL 检查
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("failed to acquire transaction timetable lock (commit): {}", e))
            })?
            .remove(txn_id);

        tracing::info!(txn_id = %txn_id, table = %req.table, "transaction committed (A63)");

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("committed")),
            ])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 回滚事务
    ///
    /// # 参数
    /// - `req`: 包含 transaction_id
    ///
    /// # 返回
    /// - 回滚状态
    pub fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 获取事务 ID
        // Bug修复：使用 req.transaction_id() 统一入口（支持 via 和 data 两种来源）。
        let txn_id = req
            .transaction_id()
            .ok_or_else(|| PksError::ValidationError("transaction_id must not be empty".into()))?;

        // L8 修复：TTL 检查 — 僵尸事务拒绝 rollback（回滚旧快照可能覆盖新写入）
        self.check_txn_ttl(txn_id)?;

        // OCC 工作集：ROLLBACK 直接清空缓冲（存储零改动，未提交数据从未进存储）。
        // 用 take_workspace 取出（而非 discard 丢弃）：事务内 SELECT 会把工作集
        // 视图（含未提交行）写入结果缓存，ROLLBACK 后若不清缓存，后续点查会
        // 命中过期条目返回已回滚的幻影行——须对涉及表 invalidate_table，与
        // COMMIT 路径（刷盘后 invalidate_table + bump_generation）对称。
        if let Some(ws) = self.take_workspace(txn_id) {
            for table in ws.tables.keys() {
                self.cache_manager
                    .invalidate_table(&self.cache_table_key(table));
                self.bump_generation(table);
            }
        }

        tracing::info!(
            txn_id = %txn_id,
            table = %req.table,
            "transaction rolled back: storage backend restores data from the transaction snapshot"
        );

        // 2. 调用存储后端回滚事务
        self.storage.rollback(txn_id)?;

        // Phase 3 表级 2PL：释放该事务持有的所有表写锁（rollback 后写入被 undo
        // 恢复，持锁期间阻塞的 SELECT 此时可读到回滚后的旧状态）。
        self.release_all_write_locks(txn_id);

        // L8: 回滚后清理开始时间
        // B76: 锁失败必须传播错误
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("failed to acquire transaction timetable lock (rollback): {}", e))
            })?
            .remove(txn_id);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("rolled_back")),
            ])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// L8 修复：检查事务是否超时（僵尸事务）
    ///
    /// 超过 TXN_TTL_SECS 秒的事务视为僵尸，拒绝 commit/rollback，
    /// 避免长时间持有快照/锁导致资源泄漏或数据不一致。
    /// 注：未在 TXN_START_TIMES 中的事务（如服务重启后残留）跳过检查，
    /// 交由存储后端自行处理（后端若已 GC 该事务会自然报错）。
    fn check_txn_ttl(&self, txn_id: &str) -> PksResult<()> {
        let elapsed = match self.txn_start_times().read() {
            Ok(times) => times.get(txn_id).map(|t| t.elapsed()),
            Err(poisoned) => {
                tracing::error!(txn_id = %txn_id, "transaction-timesheet read lock poisoned; continuing TTL check after recovery");
                poisoned.into_inner().get(txn_id).map(|t| t.elapsed())
            }
        };
        if let Some(elapsed) = elapsed
            && elapsed.as_secs() > TXN_TTL_SECS
        {
            return Err(PksError::InvalidOperation(format!(
                "transaction {} timed out ({}s > TTL {}s); commit/rollback refused; please reopen the transaction",
                txn_id,
                elapsed.as_secs(),
                TXN_TTL_SECS
            )));
        }
        Ok(())
    }

    /// OCC 工作集刷盘：逐表逐条将 pending 写入存储 + 更新索引。
    ///
    /// 顺序：先处理 Delete（清旧值索引），再 Insert/Update（写新值 + 建索引）。
    /// 索引更新统一在写存储后执行（此时行已落盘，索引指向一致）。
    ///
    /// 断电安全：所有写操作走 `_with_txn(..., Some(txn_id))`，
    /// COMMIT 前对 workspace 全部 pending 写入整批重过闸门（扫描 #3 TOCTOU 修复）。
    ///
    /// 按 (table, op) 分组调 `gate_batch_writes`（每表每操作类型一次 hook 调用，
    /// O(批)），用**真实行主键**（pending 里的 key）过门。拒绝即整个 COMMIT 失败
    /// （事务原子性），workspace 由调用方保证未取走。
    fn gate_workspace_writes(&self, workspace: &super::write_buffer::TxnWorkspace) -> PksResult<()> {
        use crate::storage::wal::WalOpType;
        use super::write_buffer::PendingWrite;

        for (table, tw) in &workspace.tables {
            if tw.pending.is_empty() {
                continue;
            }
            // 按操作类型分组（Insert/Update/Delete 各一批），保持与单条 DML 的
            // op 粒度一致——同表混合操作分 3 次过门，仍远小于逐条 N 次。
            let mut insert_keys = Vec::new();
            let mut update_keys = Vec::new();
            let mut delete_keys = Vec::new();
            for (key, pw) in &tw.pending {
                match pw {
                    PendingWrite::Insert { .. } => insert_keys.push(*key),
                    PendingWrite::Update { .. } => update_keys.push(*key),
                    PendingWrite::Delete { .. } => delete_keys.push(*key),
                }
            }
            if !insert_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Insert, table, &insert_keys)?;
            }
            if !update_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Update, table, &update_keys)?;
            }
            if !delete_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Delete, table, &delete_keys)?;
            }
        }
        Ok(())
    }

    /// OCC 读集校验（first-committer-wins）：
    /// 读集∩写集 的 key 若在"读快照之后、本 COMMIT 之前"被并发事务修改
    /// （存储当前值 ≠ 快照值），本事务基于过期快照计算的写值会覆盖对方成果
    /// （丢失更新）。检测到即拒绝提交（客户端可重读重算重试）。
    /// 只校验本事务**要写的表**——纯读表不参与写覆盖，无需校验。
    fn validate_occ_read_set(
        &self,
        txn_id: &str,
        workspace: &super::write_buffer::TxnWorkspace,
    ) -> PksResult<()> {
        for (table, tw) in &workspace.tables {
            // 只校验有 pending 写入的表（写写冲突面）
            if tw.pending.is_empty() {
                continue;
            }
            for (key, snap_row) in &tw.snapshot {
                let current = self.storage.get(table, *key)?;
                // 快照 None=读时不存在；现存在=被并发插入 → 冲突
                // 快照 Some=读时存在；现不存在/内容不同=被并发修改/删除 → 冲突
                let conflicting = match (snap_row, current) {
                    (None, None) => false,
                    (None, Some(_)) => true,
                    (Some(_), None) => true,
                    (Some(snap), Some(cur)) => snap.values != cur.values,
                };
                if conflicting {
                    return Err(PksError::TransactionError(format!(
                        "OCC write conflict on table '{table}' key {key}: row changed by a concurrent transaction since read (lost-update prevention, first-committer-wins); txn {txn_id} aborted",
                    )));
                }
            }
        }
        Ok(())
    }

    /// 存储后端（BitcaskBackend）在写时同步记 txn_journal undo 快照。
    /// 若刷盘中途崩溃，recover_pending_txns 会回滚已写入的部分。
    fn flush_workspace_to_storage(
        &self,
        txn_id: &str,
        workspace: super::write_buffer::TxnWorkspace,
    ) -> PksResult<()> {
        let pending = workspace.into_pending();

        for (table, writes) in &pending {
            // 检测表是否有辅助索引、或本批 pending 携带索引字段（$vector/$text）。
            // 后者是 H1 修复：table_needs_aux_index 只查运行时注册表 + embed 字段，
            // 与自动提交路径的 G6 同一鸡生蛋——vector store 只能由 rebuild 内的
            // index_vector_if_present 创建，冷表显式事务 insert 带 $vector 时
            // 注册表必空 → 索引收尾被跳过 → 向量静默丢（VectorSearch 永远空）。
            let batch_has_index_fields = writes.iter().any(|(_, pw)| match pw {
                super::write_buffer::PendingWrite::Insert { values, .. }
                | super::write_buffer::PendingWrite::Update { values, .. } => {
                    values
                        .keys()
                        .any(|k| k.starts_with("$vector") || k == "$text")
                }
                super::write_buffer::PendingWrite::Delete { .. } => false,
            });
            let needs_index = self.table_needs_aux_index(table) || batch_has_index_fields;

            // 阶段1：写存储（逐条带 txn_id，走 txn_journal）
            self.persist_writes(table, writes, txn_id)?;

            // H5 修复：显式事务 insert 的 ttl 随 pending 携带，落盘后补注册
            // （TTL 计时从 COMMIT 开始——行对外可见的时刻，而非语句缓冲时刻）。
            for (_, pw) in writes.iter() {
                if let super::write_buffer::PendingWrite::Insert {
                    key, ttl_secs: Some(t), ..
                } = pw
                {
                    self.ttl_manager.register(table, *key, *t);
                }
            }

            // 阶段2：更新索引（行已落盘，索引指向一致）
            if needs_index {
                self.rebuild_table_indexes(table, writes)?;
            }

            // 推进表版本号（缓存 fencing）+ 清除该表的 SELECT 结果缓存。
            // 关键：OCC 显式事务的 INSERT 在缓冲期（COMMIT 前）不会触发
            // handle_write_side_effects 的 invalidate_table（数据还在内存工作集），
            // 此时并发 SELECT 会读到存储空结果并缓存 `[]`。若 COMMIT 仅
            // bump_generation 而不清缓存，后续 SELECT 仍会命中这条过期 `[]`。
            // 因此 COMMIT 刷盘后必须同时 invalidate_table 清掉这条过期缓存，
            // 让后续 SELECT 回源读到刚提交的行。
            self.cache_manager
                .invalidate_table(&self.cache_table_key(table));
            self.bump_generation(table);
        }

        Ok(())
    }

    /// 检测表是否有辅助索引（向量/全文/嵌入），决定是否需要 index_rebuild_lock。
    /// CR-2026-09-06-A4：RwLock 中毒 unwrap 改恢复（与 insert.rs 同修复）。
    fn table_needs_aux_index(&self, table: &str) -> bool {
        #[cfg(feature = "vector-search")]
        let has_vec = self
            .vector_stores()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(table);
        #[cfg(not(feature = "vector-search"))]
        let has_vec = false;
        #[cfg(feature = "fulltext")]
        let has_text = self
            .text_indexes()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(table);
        #[cfg(not(feature = "fulltext"))]
        let has_text = false;
        let has_embed = self
            .get_entity(table)
            .map(|e| !e.embed_fields().is_empty())
            .unwrap_or(false);
        has_vec || has_text || has_embed
    }

    /// 阶段1：逐条写存储（带 txn_id，走 txn_journal）。
    fn persist_writes(
        &self,
        table: &str,
        writes: &[(i64, super::write_buffer::PendingWrite)],
        txn_id: &str,
    ) -> PksResult<()> {
        for (key, pw) in writes.iter() {
            match pw {
                super::write_buffer::PendingWrite::Insert { values, .. } => {
                    self.storage
                        .insert_with_txn(table, *key, values.clone(), Some(txn_id))?;
                }
                super::write_buffer::PendingWrite::Update {
                    values, put_mode, ..
                } => {
                    self.apply_update_storage(table, *key, values, *put_mode, txn_id)?;
                }
                super::write_buffer::PendingWrite::Delete { .. } => {
                    self.storage.delete_with_txn(table, *key, Some(txn_id))?;
                }
            }
        }
        Ok(())
    }

    /// 🟡-17.24 修复：put_mode=true 用 replace 语义（整体替换），
    /// false 用 patch 语义（合并已有值）。
    fn apply_update_storage(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, serde_json::Value>,
        put_mode: bool,
        txn_id: &str,
    ) -> PksResult<()> {
        if put_mode {
            self.storage
                .replace_with_txn(table, key, values.clone(), Some(txn_id))?;
            return Ok(());
        }
        // PATCH 语义：合并存储中已有值
        let mut merged: HashMap<String, serde_json::Value> = self
            .storage
            .get(table, key)?
            .map(|row| {
                row.iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            })
            .unwrap_or_default();
        for (k, v) in values {
            merged.insert(k.clone(), v.clone());
        }
        self.storage
            .update_with_txn(table, key, merged, Some(txn_id))?;
        Ok(())
    }

    /// 阶段2：在 index_rebuild_lock 写锁保护下重建该表辅助索引（行已落盘）。
    fn rebuild_table_indexes(
        &self,
        table: &str,
        writes: &[(i64, super::write_buffer::PendingWrite)],
    ) -> PksResult<()> {
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        for (key, pw) in writes.iter() {
            self.rebuild_index_for_write(table, *key, pw)?;
        }
        // G4 配套：COMMIT 已维护该表 GSI，标记已初始化防 ensure 重建重复压入
        self.gsi_mark_initialized(table);
        Ok(())
    }

    /// 单条写操作的辅助索引更新：Delete 清索引，Insert/Update 先清旧再重建。
    fn rebuild_index_for_write(
        &self,
        table: &str,
        key: i64,
        pw: &super::write_buffer::PendingWrite,
    ) -> PksResult<()> {
        match pw {
            super::write_buffer::PendingWrite::Delete { .. } => {
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                self.gsi_remove(key);
            }
            super::write_buffer::PendingWrite::Insert { values, .. } => {
                // 先清旧索引值，再重建
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                let mut row_data = values.clone();
                self.rebuild_indexes(table, key, &mut row_data)?;
                // G1 修复：GSI 先 remove 再 update（原只 update，同值字段
                // 重复 ptr → SELECT 重复行）。Insert 分支同样需要：key 复用
                // （delete 后同 key 再 insert）时旧条目残留。
                self.gsi_remove(key);
                if let Ok(Some(row)) = self.storage.get(table, key) {
                    self.gsi_update(&row);
                }
            }
            super::write_buffer::PendingWrite::Update { values, .. } => {
                // 先清旧索引值，再重建
                self.remove_vector_index(table, key);
                self.remove_text_index(table, key);
                // G1 修复：GSI 先 remove 再 update（同上 Insert 分支说明）。
                self.gsi_remove(key);
                // BATCH10-🔴-1 修复：Update 重建索引必须使用完整行。
                // 阶段1已将合并后的完整行写入存储，此处从存储读取最终行
                // 并叠加本次更新字段，确保向量/文本索引重建时数据完整。
                // 原代码直接用 values（仅含更新字段）会导致索引永久丢失：
                // remove_vector_index 删除了旧向量，但 row_data 不含 $vector 字段，
                // index_vector_if_present 无法重建向量索引；文本索引同理。
                let mut full_row: HashMap<String, serde_json::Value> = self
                    .storage
                    .get(table, key)?
                    .map(|row| {
                        row.iter()
                            .map(|(k, v)| (k.to_string(), v.to_json_value()))
                            .collect()
                    })
                    .unwrap_or_default();
                for (k, v) in values {
                    full_row.insert(k.clone(), v.clone());
                }
                self.rebuild_indexes(table, key, &mut full_row)?;
                // GSI 从存储读取最终行更新
                if let Ok(Some(row)) = self.storage.get(table, key) {
                    self.gsi_update(&row);
                }
            }
        }
        Ok(())
    }
}
