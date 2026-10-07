use super::*;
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

        tracing::info!(txn_id = %txn_id, table = %req.table, isolation = %self.current_isolation_level().as_sql_keyword(), "transaction started (A63, L8 TTL={}s)", TXN_TTL_SECS);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
                ("ttl_seconds".into(), json!(TXN_TTL_SECS)),
                // plan61 P1.1：回显本事务生效的隔离级（客户端 SET TRANSACTION 后
                // 可经此确认声明已落态——不再静默 no-op）。
                ("isolation_level".into(), json!(self.current_isolation_level().as_sql_keyword())),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// plan61 P1.1：读当前会话默认隔离级（SET TRANSACTION 落点权威值；
    /// 事务内 SET 即时覆写）。
    pub fn current_isolation_level(&self) -> pks_common::backend_utils::IsolationLevel {
        self.default_isolation_level
            .read()
            .map(|l| *l)
            .unwrap_or_default()
    }

    /// plan61 P1.1：设置会话默认隔离级（合法值由 [`IsolationLevel::
    /// from_sql_keyword`] 预解析——非法值在 route 层拒绝，不达此处）。
    /// 若同一 executor 正有活跃事务（executor 事务态），同步覆写 storage
    /// 侧 Transaction 记录（诊断/快照语义面；提交校验强度读的是本 getter）。
    pub fn set_isolation_level(
        &self,
        level: pks_common::backend_utils::IsolationLevel,
    ) {
        if let Ok(mut cur) = self.default_isolation_level.write() {
            *cur = level;
        }
    }

    /// plan61 P1.1（事务内 SET TRANSACTION 语义）：对**指定 txn_id** 覆写
    /// 隔离级——begin 后、commit 前生效（PG 事务内 SET 语义）。无活跃
    /// storage 事务记录时仅落会话默认（事务外 SET = 下次 begin 生效）。
    pub fn set_txn_isolation_level(
        &self,
        txn_id: &str,
        level: pks_common::backend_utils::IsolationLevel,
    ) {
        self.set_isolation_level(level);
        if let Some(pax) = self
            .storage
            .as_any()
            .downcast_ref::<pks_storage::pax_backend::PaxBackend>()
        {
            let _ = pax.set_txn_isolation(txn_id, level);
        }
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
            // plan61 P1.1 分级：RC 不防丢失更新（语句级快照）⇒ 跳校验；
            // RR/SR 执行 first-committer-wins 行级校验（SR 额外语义注记：
            // 非 SSI——无 predicate/predicate-lock，plan61 §五 明确不做）。
            let occ_check = self
                .current_isolation_level()
                .commits_with_occ_check();
            // 冲突路径必须**完整 abort 清理**（与 execute_rollback 对称）：
            // 释放表写锁 + 清 TTL 时间表 + 失效结果缓存。提前裸返回会泄漏
            // 表写锁 → 后续所有需要该表锁的事务卡到 TABLE_LOCK_TIMEOUT，
            // 高冲突负载下表现为全局挂死（tpcc 4 线程实测死锁）。
            if occ_check
                && let Err(occ_err) = self.validate_occ_read_set(txn_id, &workspace)
            {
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
        // B-8：COMMIT 终结事务，清理其保存点栈（防止跨事务泄漏）。
        self.txn_savepoints.lock().remove(txn_id);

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
        // B-8：ROLLBACK 终结事务，清理其保存点栈（防止跨事务泄漏）。
        self.txn_savepoints.lock().remove(txn_id);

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
    pub(crate) fn check_txn_ttl(&self, txn_id: &str) -> PksResult<()> {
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
    pub(crate) fn cleanup_failed_commit(&self, txn_id: &str, tables: &[String]) {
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
}
