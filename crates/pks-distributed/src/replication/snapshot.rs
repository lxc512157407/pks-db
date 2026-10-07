use super::ReplicationCoordinator;
use crate::distributed::transport::TransportError;
use crate::distributed::types::{NodeId, NodeRole, RaftLogEntry};
use crate::error::PksResult;
use crate::storage::wal::WalEntry;

impl ReplicationCoordinator {
    /// Follower 接收 Leader 的 InstallSnapshot 请求（用于新节点加入 / 日志压缩）
    pub fn handle_install_snapshot(
        &self,
        request: crate::distributed::transport::InstallSnapshotRequest,
    ) -> crate::distributed::transport::InstallSnapshotResponse {
        let mut inner = self.inner.lock();

        // 1. 检查 term
        if request.term < inner.current_term {
            return crate::distributed::transport::InstallSnapshotResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                install_ok: false, // 过期任期的请求未安装（CR-#4）
            };
        }

        // 2. 更新任期
        if request.term > inner.current_term {
            inner.current_term = request.term;
            inner.voted_for = None;
        }

        // 2.5 快照新鲜度守卫：last_included_index 落后于本地已提交位置 → 旧快照。
        // restore_snapshot 全量覆盖状态机，安装旧快照会把已 commit 的数据回滚
        // （换届/重传可触发；损坏对端可借此把副本打到任意历史点），必须拒绝。
        // 任期推进（步骤 2）保留——任期安全与快照新旧无关。
        if request.last_included_index < inner.commit_index {
            let (commit_index, term) = (inner.commit_index, inner.current_term);
            drop(inner);
            tracing::warn!(
                index = request.last_included_index,
                commit_index,
                "InstallSnapshot rejected: snapshot is older than local commit position"
            );
            return crate::distributed::transport::InstallSnapshotResponse {
                shard_id: request.shard_id,
                term,
                install_ok: false,
            };
        }

        inner.role = NodeRole::Follower;
        inner.known_leader = Some(request.leader_id);
        // P3 Pre-Vote 条件3 时效锚点：合法快照安装同样证明 Leader 此刻可达
        // （此处已过 term 检查与快照新鲜度守卫，必为合法 Leader 请求）。
        inner.last_leader_contact = Some(std::time::Instant::now());

        let response_term = inner.current_term;
        drop(inner);

        // 3. 恢复状态机
        let snapshot = crate::distributed::state_machine::Snapshot {
            last_included_index: request.last_included_index,
            last_included_term: request.last_included_term,
            data: request.data,
        };
        // plan41 §11.19：快照安装环节注入点（Follower 安装腿，restore 之前）——
        // nemesis 验证"restore 中途故障 → 显式失败响应 → Leader 重试不静默分叉"
        // （CR-2026-09-06-#4 的防线：失败必须显式，注入测试锁死此契约）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("install_snapshot_restore", |_| {
            crate::distributed::transport::InstallSnapshotResponse {
                shard_id: request.shard_id,
                term: response_term,
                install_ok: false,
            }
        });
        // CR-2026-09-06-#4：restore 失败必须显式失败，不能"只记 log 照常回成功"。
        // 原实现 Err 分支仅 tracing::error，仍返回成功响应且不推进 commit——
        // Leader 误认为该 Follower 已恢复到快照边界，后续按 next_index =
        // last_included+1 继续发增量，而 Follower 状态机仍是旧数据（且本地
        // 日志可能已被上一次成功安装截断）→ 副本静默分叉。
        // 修复：返回 Err 响应（复用 InstallSnapshotResponse 的 Err 字段），
        // Leader 侧据此重发/告警。term 更新（步骤 2）保留——任期推进是 Raft
        // 安全性要求，与快照安装是否成功无关。
        let snapshot_result = self.state_machine.restore_snapshot(&snapshot);
        let install_ok = snapshot_result.is_ok();
        match &snapshot_result {
            Err(e) => {
                tracing::error!(
                    error = %e,
                    index = request.last_included_index,
                    "install_snapshot restore failed (returning failure response; leader will retry)"
                );
            }
            Ok(_) => {
                // 4. 更新 commit_index 和 last_applied
                let mut inner = self.inner.lock();
                if request.last_included_index > inner.commit_index {
                    inner.commit_index = request.last_included_index;
                }
                // P0-D1：快照全量覆盖状态机——SM 状态即 last_included 处。
                // pending 队列整体清空（>last_included 的日志已随下方 truncate
                // 删除，≤last_included 的已包含在快照里）；apply 水位对齐快照
                // 边界，后续由 AppendEntries 按新日志重新同步。
                inner.pending_apply.clear();
                inner.last_applied = request.last_included_index;
                // P1-2: 更新 next_log_index + 快照边界 + 截断旧日志
                inner.next_log_index =
                    inner.next_log_index.max(request.last_included_index + 1);
                if let Some(ref store) = self.log_store {
                    store
                        .lock()
                        .set_last_included(request.last_included_index, request.last_included_term);
                    let _ = store.lock().truncate(request.last_included_index + 1);
                }
                tracing::info!(
                    index = request.last_included_index,
                    term = request.last_included_term,
                    "install_snapshot completed"
                );
            }
        }

        crate::distributed::transport::InstallSnapshotResponse {
            shard_id: request.shard_id,
            term: response_term,
            install_ok,
        }
    }

    /// Leader 主动创建快照（用于日志压缩）
    pub fn create_snapshot(&self) -> PksResult<crate::distributed::state_machine::Snapshot> {
        let snapshot = self.state_machine.create_snapshot()?;
        // P1-2: 持久化快照边界到 RaftLogStore（truncate 前 set）
        if let Some(ref store) = self.log_store {
            store
                .lock()
                .set_last_included(snapshot.last_included_index, snapshot.last_included_term);
        }
        // 清理快照对应的旧日志：删除 last_included_index 之后的日志
        // truncate(from_index) 保留 index < from_index 的条目
        let truncate_from = snapshot.last_included_index + 1;
        if let Some(ref store) = self.log_store
            && let Err(e) = store.lock().truncate(truncate_from)
        {
            tracing::warn!(error = %e, from_index = truncate_from, "failed to truncate raft log after snapshot");
        }
        Ok(snapshot)
    }

    /// Leader 通过 transport 发送 InstallSnapshot 到指定 peer
    pub fn install_snapshot_to_peer(
        &self,
        peer: NodeId,
        request: crate::distributed::transport::InstallSnapshotRequest,
    ) -> Result<crate::distributed::transport::InstallSnapshotResponse, TransportError> {
        // plan41 §11.19：快照安装环节注入点（Leader 发送腿）——nemesis 验证
        // "快照传输中途故障 → Leader 重试 → Follower 最终一致"。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("install_snapshot_send", |_| {
            Err(TransportError::Other(
                "injected install_snapshot_send failure".into(),
            ))
        });
        self.transport.install_snapshot(peer, request)
    }

    /// 从本地 WAL 恢复 Raft 状态
    ///
    /// Follower 节点重启后调用。将 WAL 条目重放到状态机，
    /// 然后更新 `next_log_index` 和 `commit_index`。
    ///
    /// **恢复策略**：
    /// 1. 重放 WAL → 恢复状态机
    /// 2. `next_log_index` = max LSN + 1
    /// 3. `commit_index` 保持 0（等 Leader 的 AppendEntries 更新）
    /// 4. `term` = 0（等 Leader 的 AppendEntries 学习最新 term）
    pub fn recover_from_wal(&self, entries: &[WalEntry]) -> usize {
        let applied = self.state_machine.recover_from_wal(entries);

        // 更新 next_log_index
        let max_lsn = entries.iter().map(|e| e.lsn.0).max().unwrap_or(0);
        if max_lsn > 0 {
            let mut inner = self.inner.lock();
            inner.next_log_index = max_lsn + 1;
            // commit_index 保持 0，等 Leader 更新
            tracing::info!(
                next_log_index = inner.next_log_index,
                applied,
                "raft state recovery completed"
            );
        }

        applied
    }

    /// 从 raft_log.dat 恢复（崩溃恢复主入口）
    ///
    /// **这是分布式模式下唯一的崩溃恢复路径**——单节点也走此路径。
    ///
    /// 流程：
    /// 1. 从 `RaftLogStore` 读取所有已 fsync 的完整 RaftLogEntry
    /// 2. 重放未 Apply 的条目到状态机（幂等保护：`applied_index` 之后的才 Apply）
    /// 3. 恢复 `next_log_index`、`commit_index`、`current_term`
    ///
    /// 返回成功重放的条目数。
    ///
    /// ## 语义保证
    ///
    /// - 已 fsync 到 raft_log.dat 的条目 **100% 不丢失**（即使 Apply 前断电）
    /// - 幂等：已 Apply 的条目不会重复执行（由 `PksDbStateMachine::apply` 的幂等保护保证）
    /// - 未 fsync 的尾部数据可能丢失（page cache 丢失），符合 Raft 持久化承诺
    pub fn recover_from_log_store(&self) -> usize {
        let mut entries = self.recover_log_entries();
        if entries.is_empty() {
            tracing::info!("raft_log.dat empty; nothing to recover");
            return 0;
        }
        // Multi-Raft：日志文件按 shard 分文件存储、不冗余 shard 字段——恢复重放
        // 前按本 coordinator 的 shard 打标，保证状态机 apply 去重键 (shard,index,term)
        // 正确（跨 shard 同 (index,term) 是不同条目，绝不可互相吞掉）。
        let shard = self.shard_id().0 as u64;
        for e in &mut entries {
            e.shard_id = shard;
        }

        let sm_applied = self.state_machine.last_applied();
        let max_index = entries.iter().map(|e| e.index).max().unwrap_or(0);
        let max_term = entries.iter().map(|e| e.term).max().unwrap_or(0);

        // C1: 崩溃恢复时过滤未提交事务，消除幻影数据。
        //
        // 根因：apply_wal_entry 的 Insert/Update/Delete 分支不读 txn_id，
        // 无条件落盘（state_machine.rs 的 `apply_wal_entry`）。崩溃前已 fsync 但未 Commit 的事务，
        // 重放后会变成永久数据 → 幻影行。
        //
        // 解法（恢复时分析过滤，热路径不动）：
        //   第一遍扫描全部 entries，收集所有 Commit 的 txn_id → committed 集合；
        //   第二遍重放时，DML/DDL 条目（会落真实数据/建表删表）若 txn_id 不在 committed
        //   且非 0（0=系统操作），则跳过。Begin/Commit/Abort/Checkpoint/CLR 是事务边界
        //   标记，本身不落业务数据，必须保留重放。
        use crate::storage::wal::WalOpType;
        let mut committed: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for entry in &entries {
            if entry.wal_entry.op_type == WalOpType::Commit {
                committed.insert(entry.wal_entry.txn_id.0);
            }
        }

        // 重放未 Apply 的条目（index > sm_applied.index）
        let (applied_count, skipped_uncommitted) =
            self.replay_entries_during_recovery(&entries, sm_applied, &committed);

        // 恢复 Raft 状态
        {
            let mut inner = self.inner.lock();
            inner.next_log_index = max_index + 1;
            // commit_index 恢复到已 Apply 的位置（单节点即 max_index）
            let new_commit = if self.is_single_node() {
                max_index
            } else {
                // 🔴-18.77 修复：重启后 commit_index 初始为已 apply 位置（sm_applied.index），
                // 等 leader AppendEntries/Heartbeat 驱动推进。原实现 `inner.commit_index.max(sm_applied.index)`
                // 可能保留上次 persisted commit_index（超前于 leader 实际 commit 位置）→ follower 提前 apply 未提交数据。
                sm_applied.index
            };
            inner.commit_index = new_commit;

            // term 恢复为日志中最大 term（防止过期 term 投票）
            if max_term > inner.current_term {
                inner.current_term = max_term;
                inner.voted_for = None;
            }
        }

        tracing::info!(
            total_entries = entries.len(),
            applied_count,
            skipped_uncommitted,
            max_index,
            max_term,
            "crash recovery from raft_log.dat completed (uncommitted txn mutations filtered)"
        );

        applied_count
    }

    /// 崩溃恢复时重放日志条目的辅助方法（C1：过滤未提交事务的数据变更）。
    ///
    /// 返回 `(成功 Apply 数, 跳过的未提交数据变异数)`。
    /// 语义：仅重放 `index > sm_applied.index` 的条目；数据变异（DML/DDL）若 txn_id
    /// 不在 `committed` 集合且非 0（系统操作），则跳过以避免幻影数据。
    fn replay_entries_during_recovery(
        &self,
        entries: &[RaftLogEntry],
        sm_applied: crate::distributed::state_machine::AppliedPosition,
        committed: &std::collections::HashSet<u64>,
    ) -> (usize, usize) {
        use crate::storage::wal::WalOpType;
        let is_data_mutation = |op: WalOpType| {
            matches!(
                op,
                WalOpType::Insert
                    | WalOpType::Update
                    | WalOpType::Delete
                    | WalOpType::CreateTable
                    | WalOpType::DropTable
            )
        };
        let mut applied_count = 0usize;
        let mut skipped_uncommitted = 0usize;
        for entry in entries {
            if entry.index <= sm_applied.index {
                continue; // 已 Apply，跳过
            }
            // C1: 过滤未提交事务的数据变更（txn_id=0 是系统操作，不过滤）
            let op = entry.wal_entry.op_type;
            let txn_id = entry.wal_entry.txn_id.0;
            if is_data_mutation(op) && txn_id != 0 && !committed.contains(&txn_id) {
                skipped_uncommitted += 1;
                tracing::warn!(
                    index = entry.index,
                    txn_id,
                    op = ?op,
                    table = %entry.wal_entry.table,
                    "crash recovery skipped uncommitted transaction mutation (phantom data avoidance)"
                );
                continue;
            }
            // CR-2026-09-06-E5c：重放已提交的成员变更条目到本地 config。
            // 运行期路径（Leader replicate_batch / Follower handle_append_entries）
            // 已应用 membership，但崩溃重启后 config 从静态配置文件加载——若不在
            // 恢复时重放，已 commit 的成员变更丢失，节点回到旧 Cold，majority 认知
            // 分裂（与 E5 修的运行期缺口同源）。幂等：apply_membership_change 对
            // 已存在 Add 跳过、不存在 Remove 无效果。
            if let Some(ref change) = entry.membership {
                let new_count = self.config.write().apply_membership_change(change);
                tracing::info!(
                    index = entry.index,
                    term = entry.term,
                    kind = ?change.kind,
                    new_node_count = new_count,
                    "crash recovery replayed membership change into local config"
                );
                // membership 条目不进状态机（不落存储引擎数据），计 applied 继续
                applied_count += 1;
                continue;
            }
            if let Err(e) = self.state_machine.apply(entry) {
                tracing::warn!(
                    error = %e,
                    index = entry.index,
                    "crash recovery apply failed (skipping)"
                );
            } else {
                applied_count += 1;
            }
        }
        (applied_count, skipped_uncommitted)
    }
}

#[cfg(test)]
mod snapshot_lifecycle_tests {
    use super::*;
    use crate::distributed::replication::tests::make_coordinator_single;

    #[test]
    fn create_snapshot_returns_state() {
        let coord = make_coordinator_single();
        let snap = coord.create_snapshot().expect("快照创建");
        // 空状态机快照：last_included 起步、data 存在（可空）
        let _ = snap.data;
        let _ = snap.last_included_index;
        let _ = snap.last_included_term;
    }

    #[test]
    fn create_snapshot_idempotent() {
        let coord = make_coordinator_single();
        let s1 = coord.create_snapshot().expect("首次快照");
        let s2 = coord.create_snapshot().expect("二次快照");
        // 幂等：不 panic，边界一致（空状态机两次快照同构）
        assert_eq!(s1.last_included_index, s2.last_included_index);
    }
}
