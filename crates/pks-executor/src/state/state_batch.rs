use super::*;
impl DsqpExecutor {
    /// 批量执行多个请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                    ..Default::default()
                })
            })
            .collect()
    }

    /// 批量事务执行（F4：接入真实 KV 层原子性）
    ///
    /// 复用 storage 的 begin/commit/rollback + 事务快照机制：服务端生成 txn_id
    /// （M7：防伪造），给每个 op 注入 `via["transaction_id"]`，executor 写路径会
    /// 自动调 `_with_txn(..., Some(txn_id))`，快照归属该事务。任一失败 → rollback
    /// 恢复 KV 数据；全部成功 → commit。
    ///
    /// **已知限制（预存，交互式事务 execute_rollback 同样存在）**：二级索引 / 向量 /
    /// 文本 / dedup / graph 索引不在存储快照回滚范围内，仅 KV 行可保证原子。
    /// 涉及这些索引的批量若中途失败，KV 行回滚但索引可能残留不一致。
    #[allow(clippy::cognitive_complexity)]
    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        // F4: 服务端生成 txn_id，登记开始时间
        let txn_id = {
            let id = self.next_txn_id();
            format!("txn_batch_{}", id)
        };

        // Phase 2: 扫描操作，提取 (table, key) 用于 2PC 检测
        let mut all_ops: Vec<(String, i64)> = Vec::with_capacity(batch.operations.len());
        for op in &batch.operations {
            all_ops.push((op.table.clone(), op.get_primary_key()));
        }

        // Phase 2: 检测是否需要跨分片 2PC
        let needs_2pc = self.check_needs_two_phase(&all_ops)?;

        if needs_2pc {
            // ─── 跨分片 2PC 路径 ─────────────────────────────────────────────
            // 三步时序：
            //   1. prepare_two_phase：并行向所有分片参与者发送 Prepare（打开事务）
            //   2. 逐条 execute DML：通过 RemoteShardBackend 自动路由到目标分片
            //   3. commit_two_phase / rollback_two_phase：向所有参与者发送最终决定
            //
            // 与单分片路径的区别：单分片用 storage.commit()，跨分片用
            // TwoPhaseCoordinator 并行 commit/rollback 所有分片。

            // 1. Prepare 阶段（并行向所有分片发送 Prepare）
            self.storage.prepare_two_phase(&txn_id, &all_ops)?;

            // 登记事务开始时间（prepare 成功后才登记，避免 in-doubt 事务泄漏）
            self.txn_start_times()
                .write()
                .map_err(|e| {
                    PksError::TransactionError(format!(
                        "failed to acquire transaction-timesheet lock (2PC prepare): {}",
                        e
                    ))
                })?
                .insert(txn_id.clone(), std::time::Instant::now());

            // 2. 逐条执行 DML（通过 StorageBackend 自动路由到目标分片）
            let mut responses = Vec::with_capacity(batch.operations.len());
            for op in &batch.operations {
                // 拒绝事务管理类 op
                if matches!(
                    op.operation,
                    DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
                ) {
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(PksError::InvalidOperation(format!(
                        "batch transactions must not contain Begin/Commit/Rollback operations (the transaction is managed implicitly by the batch); offending op: {}",
                        op.operation
                    )));
                }
                let mut tagged = op.clone();
                tagged.via.insert("transaction_id".into(), txn_id.clone());
                let resp = match self.execute(&tagged) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(txn_id = %txn_id, error = %e, "2PC DML execution failed, triggering rollback");
                        let _ = self.storage.rollback_two_phase(&txn_id);
                        self.discard_batch_txn_buffers(&txn_id);
                        self.remove_batch_txn_start(&txn_id);
                        return Err(e);
                    }
                };
                if resp.error.is_some() {
                    tracing::warn!(txn_id = %txn_id, "2PC operation returned an error status, triggering rollback");
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Ok(vec![resp]);
                }
                responses.push(resp);
            }

            // 3. Commit 阶段（向所有参与者发送提交决定）
            // plan41.1 批次D：写路径对显式事务是工作集缓冲——COMMIT 决定前必须
            // 刷盘，否则缓冲行静默丢失（与单分片路径同一补偿）。
            if let Some(ws) = self.take_workspace(&txn_id) {
                if let Err(fe) = self.flush_workspace_to_storage(&txn_id, ws) {
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.release_all_write_locks(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(fe);
                }
            }
            self.storage.commit_two_phase(&txn_id)?;
            self.release_all_write_locks(&txn_id);
            self.remove_batch_txn_start(&txn_id);
            return Ok(responses);
        }

        // ─── 单分片普通事务路径（原有逻辑）───
        self.storage.begin(&txn_id)?;
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("failed to acquire transaction timetable lock (batch begin): {}", e))
            })?
            .insert(txn_id.clone(), std::time::Instant::now());

        let mut responses = Vec::with_capacity(batch.operations.len());
        for op in &batch.operations {
            // 拒绝事务管理类 op：注入外层 txn_id 会与隐式事务语义冲突
            if matches!(
                op.operation,
                DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            ) {
                let _ = self.storage.rollback(&txn_id);
                self.discard_batch_txn_buffers(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Err(PksError::InvalidOperation(format!(
                    "batch transactions must not contain Begin/Commit/Rollback operations (the transaction is managed implicitly by the batch); offending op: {}",
                    op.operation
                )));
            }
            // 注入 txn_id，使该 op 的写操作归属到本批量事务（覆盖客户端可能伪造的 id）
            let mut tagged = op.clone();
            tagged.via.insert("transaction_id".into(), txn_id.clone());
            // 同时处理两种失败：execute 返回 Err（如 TableNotFound/校验失败）或 Ok(resp.error)。
            // 任一失败都必须回滚 + 清理，否则会泄漏事务快照与 txn_start_times 记录。
            let resp = match self.execute(&tagged) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(txn_id = %txn_id, error = %e, "batch transaction rolled back due to an execution error");
                    if let Err(re) = self.storage.rollback(&txn_id) {
                        tracing::error!(
                            txn_id = %txn_id, error = %re,
                            "F4: batch transaction rollback failed; KV data may be inconsistent (index rollback was already limited)"
                        );
                    }
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(e);
                }
            };
            if resp.error.is_some() {
                // 任一失败 → 回滚整个批量，恢复 KV 数据
                tracing::warn!(txn_id = %txn_id, "batch transaction rolled back because an operation returned an error status");
                if let Err(re) = self.storage.rollback(&txn_id) {
                    tracing::error!(
                        txn_id = %txn_id, error = %re,
                        "F4: batch transaction rollback failed; KV data may be inconsistent (index rollback was already limited)"
                    );
                }
                self.discard_batch_txn_buffers(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Ok(vec![resp]);
            }
            responses.push(resp);
        }

        // 全部成功 → 提交。commit 本身也可能失败（存储 flush 错误），此时必须回滚 +
        // 清理，否则会泄漏事务快照与 txn_start_times 记录，且数据停留在半提交状态。
        //
        // plan41.1 批次D（数据丢失修复）：写路径对显式事务一律工作集缓冲
        // （insert.rs persist_insert_batch H5 语义），批量事务注入的 txn_batch_*
        // 也不例外。COMMIT 前必须把工作集刷入存储（与 execute_commit 同一管线：
        // 逐条 txn_journal undo 快照 + 索引收尾），否则 storage.commit 只提交
        // 空存储事务——响应 success 而缓冲行静默丢失。此前该缺陷同时泄漏表写锁
        // （锁挂 txn_batch_* 名下永不释放，该表后续写全部卡 TABLE_LOCK_TIMEOUT）。
        if let Some(ws) = self.take_workspace(&txn_id) {
            if let Err(fe) = self.flush_workspace_to_storage(&txn_id, ws) {
                tracing::error!(txn_id = %txn_id, error = %fe, "F4: batch workspace flush failed, rolling back");
                if let Err(re) = self.storage.rollback(&txn_id) {
                    tracing::error!(
                        txn_id = %txn_id, error = %re,
                        "F4: rollback also failed after flush failure; KV data may be inconsistent"
                    );
                }
                self.release_all_write_locks(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Err(fe);
            }
        }
        if let Err(e) = self.storage.commit(&txn_id) {
            tracing::error!(txn_id = %txn_id, error = %e, "F4: batch transaction commit failed, rolling back");
            if let Err(re) = self.storage.rollback(&txn_id) {
                tracing::error!(
                    txn_id = %txn_id, error = %re,
                    "F4: rollback also failed after commit failure; KV data may be inconsistent"
                );
            }
            self.release_all_write_locks(&txn_id);
            self.remove_batch_txn_start(&txn_id);
            return Err(e);
        }
        self.release_all_write_locks(&txn_id);
        self.remove_batch_txn_start(&txn_id);
        Ok(responses)
    }

    /// F4: 批量事务结束（提交/回滚/拒绝）后清理 txn_start_times 记录。
    /// 锁失败只记日志不传播，避免掩盖原始业务错误。
    pub(crate) fn remove_batch_txn_start(&self, txn_id: &str) {
        match self.txn_start_times().write() {
            Ok(mut times) => {
                times.remove(txn_id);
            }
            Err(e) => {
                tracing::error!(txn_id = %txn_id, error = %e, "F4: failed to clean up batch transaction start time");
            }
        }
    }

    /// F4 收尾清理（plan41.1 批次D 补偿）：丢弃工作集缓冲 + 释放表写锁。
    ///
    /// 写路径对带 transaction_id 的 op 一律工作集缓冲（insert.rs H5 语义），
    /// 批量事务注入的 txn_batch_* 也不例外。错误/拒绝路径必须丢弃缓冲并
    /// 释放表写锁——否则缓冲行泄漏 + 该表后续所有写卡 TABLE_LOCK_TIMEOUT
    /// （P2x 同款锁泄漏）。
    pub(crate) fn discard_batch_txn_buffers(&self, txn_id: &str) {
        let _ = self.take_workspace(txn_id);
        self.release_all_write_locks(txn_id);
    }

    /// Phase 2: 检测操作是否需要跨分片 2PC
    pub(crate) fn check_needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        self.storage.needs_two_phase(ops)
    }
}
