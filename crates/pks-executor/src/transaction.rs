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

        // L8 修复：TTL 检查 — 超时事务拒绝 commit（避免长时间持有快照）。
        // P2x 修复（锁泄漏）：原实现只拒绝不清理——表写锁唯一释放点在成功路径
        // 之后，超时事务从此不可 commit 也不可 rollback，永久持有表写锁（该表
        // 后续所有写卡 TABLE_LOCK_TIMEOUT，只能重启进程）。拒绝时自动完成完整
        // 清理（存储回滚 + 释放锁 + 失效缓存 + 清 TTL 表）；显式 ROLLBACK 不设
        // TTL 门（见 execute_rollback），两条路都能终结僵尸。
        if self.check_txn_ttl(txn_id).is_err() {
            let tables: Vec<String> = self
                .peek_workspace(txn_id)
                .map(|ws| ws.tables.keys().cloned().collect())
                .unwrap_or_default();
            self.cleanup_failed_commit(txn_id, &tables);
            return Err(PksError::InvalidOperation(format!(
                "transaction {} timed out (TTL exceeded); it has been rolled back automatically and its write locks released",
                txn_id
            )));
        }

        // 未知事务拒绝：begin 才会在 txn_start_times 注册；此前未知 id 静默
        // 无操作成功——协议面语义错误（调用方无从得知事务根本不存在）。
        // §11.20 幂等契约恢复（2026-08-25 校准 c25fc0ed 后红）：已终结事务
        // （成功 commit 后 L8 清理移出 start_times）二次 COMMIT 幂等成功——
        // 客户端在模糊失败窗口（响应丢失/超时但事务实际已提交）重试 COMMIT
        // 必须拿到确定答案，不得报"未知事务"。finalized 登记区分两态。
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
            let finalized = self
                .txn_finalized()
                .read()
                .map_err(|e| {
                    PksError::TransactionError(format!(
                        "failed to acquire transaction finalized lock (commit): {}",
                        e
                    ))
                })?
                .contains_key(txn_id);
            if finalized {
                // 幂等成功：与首提交同构响应（status:"committed"）
                tracing::info!(txn_id = %txn_id, "duplicate COMMIT served idempotently (§11.20)");
                return Ok(DsqpResponse {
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
                });
            }
            return Err(PksError::TransactionError(format!(
                "unknown transaction: {} (not begun)",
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
        // P2x：刷盘前留存表清单——flush 消费 workspace，失败路径清理需要表名。
        let mut touched_tables: Vec<String> = Vec::new();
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
            // P2x 修复（锁泄漏 + 半提交）：flush 失败原为裸 `?` 返回——表写锁
            // 泄漏 + txn_start_times 残留（客户端重试 COMMIT 能通过未知事务检查，
            // 把半刷盘状态直接提交）。对齐 OCC abort 分支的完整清理契约（其注释
            // 明言提前裸返回 = 全局挂死，tpcc 实测死锁）。
            touched_tables.extend(workspace.tables.keys().cloned());
            if let Err(flush_err) = self.flush_workspace_to_storage(txn_id, workspace) {
                self.cleanup_failed_commit(txn_id, &touched_tables);
                return Err(flush_err);
            }
        }

        // 2. 调用存储后端提交事务
        // P2x：commit 失败同 flush 失败——完整清理防锁泄漏/半提交。
        // plan41.1 P0：COMMIT 存储提交失败注入点——刷盘完成后 commit 失败，
        // 验证 cleanup_failed_commit 走 undo（txn_journal 已刷盘部分被回滚）。
        // 用 fail::eval（值注入）而非 fail_point!（提前 return 语义）——注入
        // 错误必须流入下方清理分支，不得绕过 P2x 清偿。
        #[cfg(feature = "failpoints")]
        let commit_result: PksResult<()> = match fail::eval("txn_commit_storage", |_task| {
            PksError::Internal(format!(
                "injected txn_commit_storage failure (txn {txn_id})"
            ))
        }) {
            Some(injected) => Err(injected),
            None => self.storage.commit(txn_id),
        };
        #[cfg(not(feature = "failpoints"))]
        let commit_result: PksResult<()> = self.storage.commit(txn_id);
        if let Err(commit_err) = commit_result {
            self.cleanup_failed_commit(txn_id, &touched_tables);
            return Err(commit_err);
        }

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
        // §11.20：登记已终结（幂等契约面）；TTL 扫描顺带清理防泄漏
        if let Ok(mut fin) = self.txn_finalized().write() {
            fin.insert(txn_id.to_string(), std::time::Instant::now());
        }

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

        // L8 原实现：TTL 检查拒绝超时事务的 rollback（担心回滚旧快照覆盖新写入）。
        // P2x 修复：撤销该门——rollback 是超时事务**唯一的显式清理路径**，拒绝它
        // = 表写锁永久泄漏（僵尸锁，该表后续所有写卡 TABLE_LOCK_TIMEOUT）。且本
        // 事务仍持有这些表的写锁（2PL），快照恢复不可能覆盖并发提交的写入；
        // COMMIT 侧 TTL 拒绝现在也会自动回滚清理，本路径对已知事务恒可用。
        // 超时检测保留在 commit 侧（check_txn_ttl）。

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
    /// P2x 更新：现仅 commit 侧调用；rollback 撤门、TTL 拒绝改为自动清理。
    fn check_txn_ttl(&self, txn_id: &str) -> PksResult<()> {
        // §11.20：finalized 登记的老条目清理（2×TTL 后遗忘——幂等窗口有界，
        // 泄漏防线挂在既有 TTL 节拍上，零新增后台线程）
        if let Ok(mut fin) = self.txn_finalized().write() {
            fin.retain(|_, t| t.elapsed().as_secs() <= TXN_TTL_SECS * 2);
        }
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
                "transaction {} timed out ({}s > TTL {}s); commit refused",
                txn_id,
                elapsed.as_secs(),
                TXN_TTL_SECS
            )));
        }
        Ok(())
    }

    /// P2x：COMMIT 异常路径（TTL 超时 / flush 失败 / commit 失败）的完整清理。
    ///
    /// 契约与 OCC abort 分支一致：存储回滚（undo txn_journal 已刷盘部分，尽力
    /// 而为）→ 丢弃未刷盘缓冲（take 幂等：已取走则为 None）→ 释放全部表写锁
    /// → 失效涉及表缓存 → 清 TTL 时间表。任何一步失败只记日志不阻断——清理
    /// 路径本身出错时把其余资源清完，避免一处失败级联成僵尸。
    fn cleanup_failed_commit(&self, txn_id: &str, tables: &[String]) {
        if let Err(e) = self.storage.rollback(txn_id) {
            tracing::warn!(
                txn_id = %txn_id,
                error = %e,
                "post-failure storage rollback errored (best effort)"
            );
        }
        let _ = self.take_workspace(txn_id);
        self.release_all_write_locks(txn_id);
        for table in tables {
            self.cache_manager
                .invalidate_table(&self.cache_table_key(table));
            self.bump_generation(table);
        }
        if let Ok(mut times) = self.txn_start_times().write() {
            times.remove(txn_id);
        }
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
    ///
    /// plan41.1 批次D：F4 批量事务 COMMIT 前同样需要刷工作集（写路径对
    /// 显式事务一律工作集缓冲），pub(crate) 供 state.rs 复用同一管线。
    pub(crate) fn flush_workspace_to_storage(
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
        // plan41 §11.20：单机 DML 事务路径注入点（最后一个 failpoint 缺口）——
        // COMMIT 刷盘阶段1之前注入，验证 P2x 修复的失败路径清理契约：
        // flush 失败必须完整清理（存储回滚 + 释放锁 + 失效缓存），不得泄漏表写锁。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("txn_flush_workspace", |_| {
            Err(PksError::Internal(format!(
                "injected txn_flush_workspace failure (table {table})"
            )))
        });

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
                    self.gsi_update(table, &row);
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
                    self.gsi_update(table, &row);
                }
            }
        }
        Ok(())
    }
}

// plan41.1 P0 批次H：显式事务 Update 双语义 / Delete 刷盘 / OCC 删行冲突臂 /
// H5 TTL 补注册 / embed 索引重建 / B76 begin-rollback 中毒全口
#[cfg(test)]
#[path = "transaction_txn_writes_tests.rs"]
mod transaction_txn_writes_tests;

// plan41.1 P0：事务状态机 failpoint 套件（flush/commit 注入清偿契约 + B76 中毒锁 +
// TOCTOU 闸门拒绝 + OCC abort 对称性）。failpoints feature 门下编译。
#[cfg(all(test, feature = "failpoints"))]
#[path = "transaction_state_fp_tests.rs"]
mod transaction_state_fp_tests;

#[cfg(test)]
mod txn_deep_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "tx".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        e.entity_graph.insert("tx".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn req(op: DsqpOperation, txn: Option<&str>) -> DsqpRequest {
        let mut via = HashMap::new();
        if let Some(t) = txn {
            via.insert("transaction_id".to_string(), t.to_string());
        }
        DsqpRequest {
            operation: op,
            table: "tx".into(),
            via,
            data: json!({}),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn begin(e: &DsqpExecutor) -> String {
        let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
        resp.data[0]
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string()
    }

    #[test]
    fn commit_unknown_txn_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let err = e
                .execute(&req(DsqpOperation::Commit, Some("txn_ghost")))
                .unwrap_err();
            assert!(err.to_string().contains("unknown transaction"), "{err}");
        })
    }

    #[test]
    fn duplicate_commit_idempotent_success() {
        // §11.20：已终结事务二次 COMMIT 幂等成功（模糊失败窗口重试契约）
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin(e);
            let r1 = e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("首次 commit");
            assert_eq!(r1.status, "success");
            let r2 = e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("二次 commit 幂等");
            assert_eq!(r2.status, "success", "幂等成功非报错");
            let s = serde_json::to_string(&r2.data).unwrap();
            assert!(s.contains("committed"), "响应与首提交同构: {s}");
        })
    }

    #[test]
    fn rollback_twice_second_clean() {
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin(e);
            let r1 = e.execute(&req(DsqpOperation::Rollback, Some(&txn))).expect("rollback");
            assert_eq!(r1.status, "success");
            // 二次 rollback：storage 层报 TransactionError("not found")——显式告知
            // 未知事务（非宽容幂等，与 COMMIT 的 §11.20 幂等契约不对称：rollback
            // 无模糊失败窗口语义）。按产品行为锁定。
            let r2 = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
            assert!(r2.is_err(), "二次 rollback 显式报未知事务");
        })
    }

    #[test]
    fn txn_id_via_data_source_equivalent() {
        // Bug 修复回归：transaction_id 统一入口（via 与 data 双来源）
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin(e);
            let mut r = req(DsqpOperation::Commit, None);
            r.data = json!({"transaction_id": txn});
            let resp = e.execute(&r).expect("data 来源的 txn_id 也接受");
            assert_eq!(resp.status, "success");
        })
    }

    #[test]
    fn begin_txn_storage_registered() {
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin(e);
            // start_times 已注册（commit 不报 unknown 即证明）
            let resp = e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("注册即可 commit");
            assert_eq!(resp.status, "success");
        })
    }

    #[test]
    fn rollback_after_commit_storage_consistent() {
        // commit 后再 rollback：数据保持已提交状态（rollback 空工作集零改动）
        let e = executor();
        as_admin(&e, |e| {
            let txn = begin(e);
            // 事务内插入（缓冲）
            let mut ins = req(DsqpOperation::Insert, Some(&txn));
            ins.data = json!({"data": {"id": 7}});
            let _ = e.execute(&ins).expect("txn insert");
            let _ = e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");
            // commit 后 rollback：事务已终结 → 报未知（数据安全不破坏即可）
            let r = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
            assert!(r.is_err(), "已 commit 事务再 rollback 显式报错");
            // 数据仍在（commit 的行已落盘；row.key 是 auto_id，从 values 找 id=7）
            let scan = e.storage.scan("tx").unwrap();
            // 行存在即证 commit 落盘未被后续 rollback 破坏（值形态由
            // insert/hashmap_to_row 的往返测试覆盖，此处锁事务语义）
            assert!(!scan.is_empty(), "commit 的数据不被后续 rollback 破坏");
        })
    }
}
