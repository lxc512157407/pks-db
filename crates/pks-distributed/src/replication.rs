//! 复制协调器 — 接入 GroupCommitWal 攒批 → Raft 复制 Pipeline
//!
//! 遵循 [plans/分布式.md §三-3.3 / Phase 1 工程分解](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 核心设计：单层攒批 + 并行复制
//!
//! WAL 层是唯一攒批点。一个 `max_wait` 窗口攒出来的 batch 同时做两件事：
//!
//! ```text
//! collect_batch → 批量写本地 WAL（即 Raft Log）─┐
//!                 ├ 并行 ─→ 等 majority ACK → 通知调用方
//!                 └→ 发 AppendEntries 给 Followers（不攒批）
//! ```
//!
//! fsync 与网络复制**并行**，总延迟 = `max(T_fsync, T_rtt)` 而非 `T_fsync + T_rtt`。
//!
//! ## AckLevel 语义
//!
//! | 级别 | 返回时机 |
//! |------|---------|
//! | `Majority` | 本地 fsync **且** majority ACK |
//! | `LeaderOnly` | 本地 fsync（复制在后台继续） |

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use super::hlc::HlcClock;
use super::state_machine::RaftStateMachine;
use super::transport::{
    AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport, TransportError,
};
use super::types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry};
use crate::error::{PksError, PksResult};
use crate::storage::wal::{TxnId, WalEntry, WalLsn};

/// 复制协调器
///
/// 负责：
/// 1. 接收写入请求（从 GroupCommitWal 攒批输出）
/// 2. 分配 Raft term/index
/// 3. 并行执行本地 fsync + AppendEntries 复制
/// 4. 根据 AckLevel 决定何时通知调用方
/// 5. 跟踪各 Follower 的 match_index
/// 6. 推进 commitIndex
/// 7. P1-2：成员变更（AddNode/RemoveNode 单步变更）
pub struct ReplicationCoordinator {
    /// 所属分片 ID（Multi-Raft：每个 shard 独立 coordinator + 独立 Raft 日志）
    shard_id: super::shard_router::ShardId,
    /// 集群配置（RwLock 支持 P1-2 运行时成员变更）
    config: RwLock<ClusterConfig>,
    /// 传输层
    transport: Arc<dyn ReplicationTransport>,
    /// 状态机
    state_machine: Arc<dyn RaftStateMachine>,
    /// HLC 时钟
    hlc: Arc<HlcClock>,
    /// Raft 日志持久化存储（可选：None = 纯内存模式，用于测试）
    log_store: Option<Mutex<super::raft_log::RaftLogStore>>,
    /// Raft 状态持久化（term/voted_for）
    state_store: Option<super::raft_log::RaftStateStore>,

    // ─── Raft 状态（受 lock 保护）───
    inner: Mutex<RaftInner>,
}

struct RaftInner {
    /// 当前角色
    role: NodeRole,
    /// 当前任期号
    current_term: u64,
    /// 本轮投给的候选人（None = 尚未投票）
    voted_for: Option<NodeId>,
    /// 已知的最高任期号
    known_leader: Option<NodeId>,
    /// 下一条待分配的日志 index（从 1 开始）
    next_log_index: u64,
    /// 已提交的日志 index（多数派确认）
    commit_index: u64,
    /// 各 Follower 的 match_index（已确认复制的最高 index）
    match_index: std::collections::HashMap<NodeId, u64>,
    /// 各 Follower 的 next_index（下一次发送 AppendEntries 的起始 index）
    next_index: std::collections::HashMap<NodeId, u64>,
}

impl ReplicationCoordinator {
    /// 创建复制协调器（默认 shard_id=0，兼容单 group 场景）
    pub fn new(
        config: ClusterConfig,
        transport: Arc<dyn ReplicationTransport>,
        state_machine: Arc<dyn RaftStateMachine>,
        hlc: Arc<HlcClock>,
    ) -> Self {
        Self::with_persistence(config, transport, state_machine, hlc, None, None)
    }

    /// 创建带持久化的复制协调器（默认 shard_id=0）
    pub fn with_persistence(
        config: ClusterConfig,
        transport: Arc<dyn ReplicationTransport>,
        state_machine: Arc<dyn RaftStateMachine>,
        hlc: Arc<HlcClock>,
        log_store: Option<super::raft_log::RaftLogStore>,
        state_store: Option<super::raft_log::RaftStateStore>,
    ) -> Self {
        Self::with_persistence_for_shard(
            super::shard_router::ShardId::new(0),
            config,
            transport,
            state_machine,
            hlc,
            log_store,
            state_store,
        )
    }

    /// 创建带持久化的复制协调器（Multi-Raft：指定 shard_id）
    pub fn with_persistence_for_shard(
        shard_id: super::shard_router::ShardId,
        config: ClusterConfig,
        transport: Arc<dyn ReplicationTransport>,
        state_machine: Arc<dyn RaftStateMachine>,
        hlc: Arc<HlcClock>,
        log_store: Option<super::raft_log::RaftLogStore>,
        state_store: Option<super::raft_log::RaftStateStore>,
    ) -> Self {
        let is_single = config.replication.is_single_node();
        let sm_applied = state_machine.last_applied();

        let mut match_index = std::collections::HashMap::new();
        let mut next_index = std::collections::HashMap::new();

        if !is_single {
            for node in &config.nodes {
                if node.id != config.local_id {
                    match_index.insert(node.id, 0);
                    next_index.insert(node.id, sm_applied.index + 1);
                }
            }
        }

        // 从持久化恢复 current_term 和 voted_for
        let (current_term, voted_for) = if let Some(ref store) = state_store {
            match store.load() {
                Ok((t, v)) => (t, v),
                Err(e) => {
                    tracing::warn!(error = %e, "raft_state 恢复失败，使用默认值");
                    (0, None)
                }
            }
        } else {
            (0, None)
        };

        // 从持久化恢复 next_log_index
        let next_log_index = if let Some(ref store) = log_store {
            store.next_index()
        } else {
            sm_applied.index + 1
        };

        Self {
            shard_id,
            config: RwLock::new(config),
            transport,
            state_machine,
            hlc,
            log_store: log_store.map(Mutex::new),
            state_store,
            inner: Mutex::new(RaftInner {
                role: if is_single {
                    NodeRole::Leader
                } else {
                    NodeRole::Follower
                },
                current_term,
                voted_for,
                known_leader: None,
                next_log_index,
                commit_index: sm_applied.index,
                match_index,
                next_index,
            }),
        }
    }

    /// 获取所属分片 ID
    pub fn shard_id(&self) -> super::shard_router::ShardId {
        self.shard_id
    }

    /// 持久化当前 Raft 状态（term + voted_for）
    pub fn persist_state(&self) {
        if let Some(ref store) = self.state_store {
            let (term, voted) = {
                let inner = self.inner.lock();
                (inner.current_term, inner.voted_for)
            };
            if let Err(e) = store.save(term, voted) {
                tracing::warn!(error = %e, "raft_state 持久化失败");
            }
        }
    }

    /// 持久化完整的 Raft 日志条目（含 WalEntry 全部字段）
    ///
    /// - `wait_fsync = true`：同步等待 fsync 完成（AckLevel::Majority / Follower 必须同步）
    /// - `wait_fsync = false`：异步 fsync，立即返回（AckLevel::LeaderOnly 可异步）
    pub fn persist_entries(&self, entries: &[RaftLogEntry], wait_fsync: bool) {
        if let Some(ref store) = self.log_store {
            let mut store = store.lock();
            if let Err(e) = store.append_entries(entries, wait_fsync) {
                tracing::warn!(error = %e, "raft_log 持久化失败");
            }
        }
    }

    /// 从 raft_log.dat 恢复完整日志条目（崩溃恢复）
    ///
    /// Leader/Follower 重启后调用，重放未 Apply 的条目到状态机。
    pub fn recover_log_entries(&self) -> Vec<RaftLogEntry> {
        if let Some(ref store) = self.log_store {
            match store.lock().recover_all_entries() {
                Ok(entries) => {
                    tracing::info!(count = entries.len(), "从 raft_log.dat 恢复日志条目");
                    entries
                }
                Err(e) => {
                    tracing::warn!(error = %e, "raft_log 恢复失败，返回空列表");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    }

    // ─── P1-2: 成员变更（AddNode/RemoveNode 单步变更） ─────────────────────────

    /// 提议添加节点（单步成员变更 — Joint Consensus 简化版）
    ///
    /// Leader 将成员变更作为特殊 Raft 日志条目复制到 Followers。
    /// commit 后，所有节点应用 Cold → Cnew 单步跳转。
    pub fn propose_add_node(&self, node: super::types::NodeAddr) -> PksResult<()> {
        self.propose_membership_change(super::membership::MembershipChange::add_node(node))
    }

    /// 提议移除节点（单步成员变更）
    pub fn propose_remove_node(&self, node_id: NodeId) -> PksResult<()> {
        let change = {
            let config = self.config.read();
            super::membership::MembershipChange::remove_node_by_id(node_id, &config)
                .ok_or_else(|| PksError::Internal(format!("node {} does not exist", node_id)))?
        };
        self.propose_membership_change(change)
    }

    /// 成员变更内部实现：校验 → 构造 Raft 日志 → 复制 → commit 后应用
    fn propose_membership_change(
        &self,
        change: super::membership::MembershipChange,
    ) -> PksResult<()> {
        if !self.is_leader() {
            return Err(PksError::Internal("non-Leader node cannot propose membership change".into()));
        }

        {
            let config = self.config.read();
            if let Err(reason) = config.validate_membership_change(&change) {
                return Err(PksError::Internal(format!("membership change validation failed: {}", reason)));
            }
        }

        let (term, index) = {
            let mut inner = self.inner.lock();
            let term = inner.current_term;
            let index = inner.next_log_index;
            inner.next_log_index += 1;
            (term, index)
        };
        let raft_entry = RaftLogEntry::new_membership(term, index, change.clone());

        // 成员变更必须同步 fsync（Majority 级别）
        self.persist_entries(std::slice::from_ref(&raft_entry), true);

        if self.is_single_node() {
            self.config.write().apply_membership_change(&change);
            let mut inner = self.inner.lock();
            inner.commit_index = inner.commit_index.max(index);
            return Ok(());
        }

        let entries = vec![raft_entry.clone()];
        match self.replicate_to_followers(term, &entries, AckLevel::Majority) {
            Ok(acked_count) => {
                self.update_match_index(&entries);
                self.advance_commit_index_multi(index, acked_count);

                self.config.write().apply_membership_change(&change);

                let mut inner = self.inner.lock();
                if change.is_add() {
                    inner.match_index.insert(change.target_id(), 0);
                    inner.next_index.insert(change.target_id(), index + 1);
                    tracing::info!(node = %change.target_id(), index, "新节点加入，已初始化 match/next_index");
                } else if change.is_remove() {
                    inner.match_index.remove(&change.target_id());
                    inner.next_index.remove(&change.target_id());
                    tracing::info!(node = %change.target_id(), index, "节点移除，已清理 match/next_index");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "成员变更复制失败");
                return Err(PksError::Internal(format!("membership change replication failed: {}", e)));
            }
        }

        Ok(())
    }

    // ─── 公共 API ───

    /// 当前角色
    pub fn role(&self) -> NodeRole {
        self.inner.lock().role
    }

    /// 当前任期号
    pub fn current_term(&self) -> u64 {
        self.inner.lock().current_term
    }

    /// 是否为 Leader
    pub fn is_leader(&self) -> bool {
        self.role().is_leader()
    }

    /// commit index
    pub fn commit_index(&self) -> u64 {
        self.inner.lock().commit_index
    }

    /// 下一条要分配的日志 index（= 最后一条 + 1）
    pub fn next_log_index(&self) -> u64 {
        self.inner.lock().next_log_index
    }

    /// 查给定 index 的日志条目 term（用于 Election Restriction 的 last_log_term）
    pub fn last_log_term(&self, index: u64) -> u64 {
        if index == 0 {
            return 0;
        }
        if let Some(ref store) = self.log_store
            && let Some(term) = store.lock().term_for_index(index)
        {
            return term;
        }
        // 无 log_store 或查不到：回退到 current_term（保守估计）
        self.inner.lock().current_term
    }

    /// 是否为单节点模式
    pub fn is_single_node(&self) -> bool {
        self.config.read().replication.is_single_node()
    }

    /// HLC 时钟引用（供 runtime 做 peer 时钟对齐 / split 重建 coordinator）
    pub fn hlc(&self) -> &Arc<HlcClock> {
        &self.hlc
    }

    /// 传输层引用（split 重建 per-shard coordinator 时复用）
    pub fn transport(&self) -> &Arc<dyn ReplicationTransport> {
        &self.transport
    }

    /// 状态机引用（split 重建 per-shard coordinator 时复用）
    pub fn state_machine(&self) -> &Arc<dyn RaftStateMachine> {
        &self.state_machine
    }

    /// 当前已知的 Leader 节点 ID（Follower 视角）
    ///
    /// Leader 时返回自身 ID。单节点模式返回自身 ID。
    pub fn known_leader(&self) -> Option<NodeId> {
        self.inner.lock().known_leader
    }

    /// Leader 的 RPC 地址（用于客户端重定向）
    pub fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        let leader_id = self.inner.lock().known_leader?;
        self.config
            .read()
            .nodes
            .iter()
            .find(|n| n.id == leader_id)
            .map(|n| n.rpc_addr)
    }

    /// Follower 接收 Leader 的 InstallSnapshot 请求（用于新节点加入 / 日志压缩）
    pub fn handle_install_snapshot(
        &self,
        request: super::transport::InstallSnapshotRequest,
    ) -> super::transport::InstallSnapshotResponse {
        let mut inner = self.inner.lock();

        // 1. 检查 term
        if request.term < inner.current_term {
            return super::transport::InstallSnapshotResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
            };
        }

        // 2. 更新任期
        if request.term > inner.current_term {
            inner.current_term = request.term;
            inner.voted_for = None;
        }
        inner.role = NodeRole::Follower;
        inner.known_leader = Some(request.leader_id);

        let response_term = inner.current_term;
        drop(inner);

        // 3. 恢复状态机
        let snapshot = super::state_machine::Snapshot {
            last_included_index: request.last_included_index,
            last_included_term: request.last_included_term,
            data: request.data,
        };
        if let Err(e) = self.state_machine.restore_snapshot(&snapshot) {
            tracing::error!(error = %e, "InstallSnapshot 恢复失败");
        } else {
            // 4. 更新 commit_index 和 last_applied
            let mut inner = self.inner.lock();
            if request.last_included_index > inner.commit_index {
                inner.commit_index = request.last_included_index;
            }
            // P1-2: 更新 next_log_index + 快照边界 + 截断旧日志
            inner.next_log_index = inner.next_log_index.max(request.last_included_index + 1);
            if let Some(ref store) = self.log_store {
                store
                    .lock()
                    .set_last_included(request.last_included_index, request.last_included_term);
                let _ = store.lock().truncate(request.last_included_index + 1);
            }
            tracing::info!(
                index = request.last_included_index,
                term = request.last_included_term,
                "InstallSnapshot 完成"
            );
        }

        super::transport::InstallSnapshotResponse {
            shard_id: request.shard_id,
            term: response_term,
        }
    }

    /// Leader 主动创建快照（用于日志压缩）
    pub fn create_snapshot(&self) -> PksResult<super::state_machine::Snapshot> {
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
            tracing::warn!(error = %e, from_index = truncate_from, "快照后清理 Raft 日志失败");
        }
        Ok(snapshot)
    }

    /// Leader 通过 transport 发送 InstallSnapshot 到指定 peer
    pub fn install_snapshot_to_peer(
        &self,
        peer: NodeId,
        request: super::transport::InstallSnapshotRequest,
    ) -> Result<super::transport::InstallSnapshotResponse, TransportError> {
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
                "Raft 状态恢复完成"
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
        let entries = self.recover_log_entries();
        if entries.is_empty() {
            tracing::info!("raft_log.dat 为空，无需恢复");
            return 0;
        }

        let sm_applied = self.state_machine.last_applied();
        let max_index = entries.iter().map(|e| e.index).max().unwrap_or(0);
        let max_term = entries.iter().map(|e| e.term).max().unwrap_or(0);

        // C1: 崩溃恢复时过滤未提交事务，消除幻影数据。
        //
        // 根因：apply_wal_entry 的 Insert/Update/Delete 分支不读 txn_id，
        // 无条件落盘（state_machine.rs:378-437）。崩溃前已 fsync 但未 Commit 的事务，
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
            "从 raft_log.dat 崩溃恢复完成（未提交事务数据变更已过滤）"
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
        sm_applied: super::state_machine::AppliedPosition,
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
                    "崩溃恢复跳过未提交事务的数据变更（避免幻影数据）"
                );
                continue;
            }
            if let Err(e) = self.state_machine.apply(entry) {
                tracing::warn!(
                    error = %e,
                    index = entry.index,
                    "崩溃恢复 Apply 失败（跳过）"
                );
            } else {
                applied_count += 1;
            }
        }
        (applied_count, skipped_uncommitted)
    }

    /// 复制一批 WalEntry
    ///
    /// 这是 GroupCommitWal 攒批后调用的入口。一个 batch 同时做 fsync + 复制。
    ///
    /// 返回所有 entry 的 `(term, index)`。
    pub fn replicate_batch(
        &self,
        entries: Vec<WalEntry>,
        ack_level: AckLevel,
    ) -> PksResult<Vec<(u64, u64)>> {
        // P0-3: 时钟降级拒绝写入
        if self.hlc.health() == super::hlc::ClockHealth::Degraded {
            return Err(crate::error::PksError::Internal(
                "时钟漂移超限（CLOCK_SKEW_EXCEEDED），拒绝写入".into(),
            ));
        }

        if entries.is_empty() {
            return Ok(Vec::new());
        }

        let is_single = self.is_single_node();

        // 1. 分配 term/index
        let (term, start_index, raft_entries) = {
            let mut inner = self.inner.lock();
            let term = inner.current_term;
            let start = inner.next_log_index;
            let raft_entries: Vec<RaftLogEntry> = entries
                .into_iter()
                .enumerate()
                .map(|(i, wal_entry)| RaftLogEntry {
                    term,
                    index: start + i as u64,
                    wal_entry,
                    membership: None,
                })
                .collect();
            inner.next_log_index += raft_entries.len() as u64;
            (term, start, raft_entries)
        };

        // ─── ParallelRaft Phase 2：本地 fsync 与网络复制并行 ───
        //
        // 标准 Raft：fsync → 复制 → commit，总延迟 = T_fsync + T_rtt
        // ParallelRaft：fsync ∥ 复制 → commit，总延迟 = max(T_fsync, T_rtt)
        //
        // 安全性论证（参考 PolarFS ParallelRaft / eBay NuRaft）：
        // 多数派 Follower 已持有日志时，即使 Leader 本地 fsync 未完成就 commit，
        // Leader 宕机后新 Leader 仍有该日志 → 多数派原则依然成立，RPO = 0。
        let wait_fsync = ack_level.needs_sync_fsync() || is_single;

        // 单节点：无网络复制，直接串行 fsync + Apply
        if is_single {
            self.persist_entries(&raft_entries, wait_fsync);
            for entry in &raft_entries {
                self.state_machine.apply(entry)?;
            }
            let last_index = start_index + raft_entries.len() as u64 - 1;
            self.advance_commit_index_single(last_index);
            return Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect());
        }

        // 多节点：fsync 与网络复制并行执行
        let last_index = start_index + raft_entries.len() as u64 - 1;

        let (persist_done, replication_result) = std::thread::scope(|s| {
            // 线程 A：本地 fsync（持久化 Raft 日志）
            let persist_handle = s.spawn(|| {
                self.persist_entries(&raft_entries, wait_fsync);
                true
            });

            // 主线程：并行发送 AppendEntries 到所有 Follower（Phase 1 已并行化）
            let repl = self.replicate_to_followers(term, &raft_entries, ack_level);

            // 等待本地 fsync 完成（与网络复制并行，取 max 而非 sum）
            let persisted = persist_handle.join().unwrap_or(false);
            (persisted, repl)
        });

        if !persist_done {
            tracing::warn!("本地 Raft 日志持久化线程异常退出");
        }

        // Apply 到本地状态机（fsync 与复制均已完成）
        for entry in &raft_entries {
            self.state_machine.apply(entry)?;
        }

        match replication_result {
            Ok(acked_count) => {
                // 更新 match_index
                self.update_match_index(&raft_entries);

                // 根据 AckLevel 决定是否等待 majority
                match ack_level {
                    AckLevel::Majority | AckLevel::Parallel => {
                        // 已等待 majority ACK（Parallel 不等 fsync，Majority 等 fsync）
                        self.advance_commit_index_multi(last_index, acked_count);
                        // 🔴 安全修复：majority 未达成时必须返回 Err——否则客户端收到假成功，
                        // Leader crash 后该条目被新 Leader 覆盖 = 数据真丢失。
                        let majority = self.config.read().replication.majority();
                        if acked_count < majority {
                            tracing::warn!(
                                acked_count,
                                majority,
                                entries = raft_entries.len(),
                                "Raft 写入未达 majority：Leader 本地已持久化但未 committed，拒绝向客户端报告成功"
                            );
                            return Err(crate::error::PksError::Internal(format!(
                                "Raft 复制未达多数派（{}/{}），写入未 committed，请重试",
                                acked_count, majority
                            )));
                        }
                    }
                    AckLevel::LeaderOnly => {
                        // 不等待 ACK，commit_index 由后台 heartbeat 推进
                        // ⚠️ LeaderOnly 风险：Leader crash 时未复制的写入会丢，仅在容忍丢数据的场景使用
                    }
                }
            }
            Err(e) => {
                // 🔴 安全修复：复制失败（网络错误）时不能返回 Ok——客户端会以为成功。
                // Leader 本地已持久化但 majority 未达成，commit_index 未推进。
                // 必须返回 Err 让客户端知道写入未确认，由客户端决定重试。
                tracing::warn!(
                    error = %e,
                    entries = raft_entries.len(),
                    "Raft 复制失败：Leader 本地已持久化但 commit_index 未推进，拒绝向客户端报告成功"
                );
                return Err(crate::error::PksError::Internal(format!(
                    "Raft 复制失败（{}），写入未 committed，请重试",
                    e
                )));
            }
        }

        Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect())
    }

    /// 将日志条目复制到所有 Follower
    ///
    /// 返回成功 ACK 的节点数（含 Leader 自己）。
    fn replicate_to_followers(
        &self,
        term: u64,
        entries: &[RaftLogEntry],
        _ack_level: AckLevel,
    ) -> Result<usize, TransportError> {
        let peers: Vec<NodeId> = {
            let inner = self.inner.lock();
            inner.match_index.keys().copied().collect()
        };

        if peers.is_empty() {
            return Ok(1); // 只有 Leader 自己
        }

        // 🟠-3 修复：prev_log_term 不再简化假设为当前 term，而是从本地日志查真实 term。
        // 日志分叉场景下（分区+选举），同一 index 可能有不同 term 的条目，
        // prevLogTerm 检查是 Raft 防止冲突的核心机制。
        let prev_log_index = entries.first().map(|e| e.index).unwrap_or(1) - 1;
        let prev_log_term = if prev_log_index == 0 {
            0
        } else if let Some(ref store) = self.log_store {
            store.lock().term_for_index(prev_log_index).unwrap_or(term)
        } else {
            // 无 log_store（纯内存模式）：回退到原简化假设
            term
        };

        let leader_commit = self.inner.lock().commit_index;

        let request = AppendEntriesRequest {
            shard_id: self.shard_id.0,
            term,
            leader_id: self.config.read().local_id,
            prev_log_index,
            prev_log_term,
            entries: entries.to_vec(),
            leader_commit,
            leader_hlc_ts: self.hlc.now().encode(),
        };

        // P1-2: 快照回退——若某 peer 的 next_index 已被快照截断，改发 InstallSnapshot。
        // 落后 Follower 的 AppendEntries 会一直失败（prev_log_index 条目已删），
        // 必须用快照补齐才能追上。
        let last_included = self
            .log_store
            .as_ref()
            .map(|s| s.lock().last_included_index())
            .unwrap_or(0);
        let peers_need_snapshot: Vec<NodeId> = if last_included > 0 {
            let inner = self.inner.lock();
            peers
                .iter()
                .copied()
                .filter(|&pid| {
                    let ni = inner.next_index.get(&pid).copied().unwrap_or(1);
                    ni <= last_included
                })
                .collect()
        } else {
            Vec::new()
        };
        // 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）
        self.install_snapshot_to_lagging_peers(&peers_need_snapshot, last_included);
        // 只对不需要快照的 peer 发 AppendEntries
        let peers_ae: Vec<NodeId> = peers
            .iter()
            .copied()
            .filter(|pid| !peers_need_snapshot.contains(pid))
            .collect();

        // 并行发送给所有 Follower（带 per-peer 重试：日志不匹配时降 next_index 重发）
        let majority = self.config.read().replication.majority();
        let transport_ref = &self.transport;

        let results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)> =
            std::thread::scope(|s| {
                let handles: Vec<_> = peers_ae
                    .iter()
                    .map(|&peer_id| {
                        let req_clone = request.clone();
                        s.spawn(move || {
                            self.replicate_to_single_peer(
                                peer_id,
                                &req_clone,
                                entries,
                                term,
                                transport_ref,
                            )
                        })
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });

        let _ = majority; // 暂未在并行模式下使用（已全部发出）

        // 处理结果（顺序不重要，因为已经并行完成）
        let (ack_count, matched) = Self::collect_replication_results(results, majority);

        // 批量更新 match_index（来自 AppendEntriesResponse 精确值）
        if !matched.is_empty() {
            self.update_match_index_from_responses(matched);
        }

        Ok(ack_count)
    }

    /// 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）。
    ///
    /// 仅做副作用（创建快照 + 发送 + 日志），无返回值。
    fn install_snapshot_to_lagging_peers(
        &self,
        peers_need_snapshot: &[NodeId],
        last_included: u64,
    ) {
        for &peer_id in peers_need_snapshot {
            tracing::info!(
                peer = ?peer_id,
                last_included,
                "P1-2: peer next_index <= last_included_index，改发 InstallSnapshot"
            );
            // 构造快照请求（先创建快照再发）
            match self.create_snapshot() {
                Ok(snapshot) => {
                    let req = super::transport::InstallSnapshotRequest {
                        shard_id: self.shard_id.0,
                        term: self.inner.lock().current_term,
                        leader_id: self.config.read().local_id,
                        last_included_index: snapshot.last_included_index,
                        last_included_term: snapshot.last_included_term,
                        data: snapshot.data,
                        done: true, // 单次发送完整快照
                    };
                    if let Err(e) = self.install_snapshot_to_peer(peer_id, req) {
                        tracing::warn!(peer = ?peer_id, error = %e, "InstallSnapshot 失败");
                    }
                }
                Err(e) => {
                    tracing::warn!(peer = ?peer_id, error = %e, "创建快照失败，无法 InstallSnapshot");
                }
            }
        }
    }

    /// 单个 peer 的 AppendEntries 发送，带 per-peer 重试循环。
    ///
    /// Follower 拒绝（日志不匹配）时降 next_index 退后重发，
    /// 直到 Follower 接受或退到 prev_log_index=0（从头重传）。
    /// 返回 `(peer_id, 最终响应)`。
    fn replicate_to_single_peer(
        &self,
        peer_id: NodeId,
        request: &AppendEntriesRequest,
        entries: &[RaftLogEntry],
        term: u64,
        transport: &Arc<dyn ReplicationTransport>,
    ) -> (NodeId, Result<AppendEntriesResponse, TransportError>) {
        let req_owned = request.clone();
        let mut resp = transport.append_entries(peer_id, req_owned.clone());
        let mut retries = 0;
        while retries < entries.len() + 2 {
            match &resp {
                Ok(r) if !r.success => {
                    // Follower 日志不匹配，降 next_index 重试
                    let prev_idx = {
                        let inner = self.inner.lock();
                        let ni = inner.next_index.get(&peer_id).copied().unwrap_or(1);
                        ni.saturating_sub(1)
                    };
                    // 如果已经退到 0 仍失败，放弃重试
                    if prev_idx == 0 && retries > 0 {
                        break;
                    }
                    self.decrement_next_index(peer_id);
                    let ni = {
                        let inner = self.inner.lock();
                        inner.next_index.get(&peer_id).copied().unwrap_or(1)
                    };
                    // 构造退后后的请求：prev_log_index = ni-1
                    let prev_log_index = ni.saturating_sub(1);
                    let prev_log_term = if prev_log_index == 0 {
                        0
                    } else if let Some(ref store) = self.log_store {
                        store.lock().term_for_index(prev_log_index).unwrap_or(term)
                    } else {
                        term // 内存模式回退
                    };
                    let retry_req = AppendEntriesRequest {
                        shard_id: req_owned.shard_id,
                        term: req_owned.term,
                        leader_id: req_owned.leader_id,
                        prev_log_index,
                        prev_log_term,
                        entries: entries.to_vec(),
                        leader_commit: req_owned.leader_commit,
                        leader_hlc_ts: req_owned.leader_hlc_ts,
                    };
                    resp = transport.append_entries(peer_id, retry_req);
                    retries += 1;
                }
                _ => break,
            }
        }
        (peer_id, resp)
    }

    /// 汇总并行复制结果。
    ///
    /// 返回 `(ack_count, matched)`：ack_count 含 Leader 自己的一票；
    /// matched 收集成功 ACK 的 `(peer_id, match_index)`。
    fn collect_replication_results(
        results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)>,
        majority: usize,
    ) -> (usize, Vec<(NodeId, u64)>) {
        let mut ack_count = 1; // Leader 自己算一票
        let mut matched: Vec<(NodeId, u64)> = Vec::new();
        for (peer_id, resp) in results {
            match resp {
                Ok(resp) => {
                    if resp.success {
                        ack_count += 1;
                        // 精确收集该 Follower 确认的 match_index（来自 AppendEntriesResponse）
                        matched.push((peer_id, resp.match_index));
                        tracing::trace!(
                            peer = %peer_id,
                            match_index = resp.match_index,
                            ack_count,
                            majority,
                            "Follower ACK 成功"
                        );
                    }
                    // success=false 的 Follower 已在 per-peer 重试循环中尽力追齐，
                    // 仍失败则跳过（heartbeat 会后续补齐）。
                }
                Err(e) => {
                    tracing::warn!(peer = %peer_id, error = %e, "Follower 复制失败");
                }
            }
            // 注：并行模式无提前返回优化（已全部发出），
            // 但若 Majority 级别，达到 majority 后即可释放等待者
        }
        (ack_count, matched)
    }

    /// 更新各 Follower 的 match_index
    fn update_match_index(&self, entries: &[RaftLogEntry]) {
        let last_index = entries.last().map(|e| e.index).unwrap_or(0);
        let mut inner = self.inner.lock();
        for mi in inner.match_index.values_mut() {
            // 简化：假设所有成功 ACK 的 Follower 都到了 last_index
            // 完整版需要根据 AppendEntriesResponse.match_index 精确更新
            *mi = (*mi).max(last_index);
        }
    }

    /// 根据 AppendEntriesResponse 精确更新 match_index
    ///
    /// 仅更新本次成功 ACK 的 Follower，未 ACK 的保持原值。
    /// 比 `update_match_index` 更精确，避免对未响应 Follower 的错误推进。
    fn update_match_index_from_responses(&self, matched: Vec<(NodeId, u64)>) {
        let mut inner = self.inner.lock();
        for (peer_id, mi) in matched {
            if let Some(slot) = inner.match_index.get_mut(&peer_id) {
                // match_index 单调递增：取 max
                if mi > *slot {
                    *slot = mi;
                }
            }
        }
    }

    /// 递减某 Follower 的 next_index（日志不匹配时回退）
    fn decrement_next_index(&self, node_id: NodeId) {
        let mut inner = self.inner.lock();
        if let Some(ni) = inner.next_index.get_mut(&node_id) {
            *ni = ni.saturating_sub(1).max(1);
        }
    }

    /// 单节点模式：推进 commitIndex
    fn advance_commit_index_single(&self, last_applied: u64) {
        let mut inner = self.inner.lock();
        if last_applied > inner.commit_index {
            inner.commit_index = last_applied;
        }
    }

    /// 多节点模式：根据 ACK 数推进 commitIndex
    /// P0-2 Figure 8：只推进 current_term 的条目（旧 term 条目不能直接 commit）
    fn advance_commit_index_multi(&self, last_index: u64, ack_count: usize) {
        let majority = self.config.read().replication.majority();
        if ack_count >= majority {
            let mut inner = self.inner.lock();
            // Figure 8 安全检查：last_index 对应的条目 term 必须 == current_term
            let last_term = if let Some(ref store) = self.log_store {
                store.lock().term_for_index(last_index)
            } else {
                // 无 log_store：用 current_term 作保守值（当前 batch 全用 current_term 构造）
                Some(inner.current_term)
            };
            if last_term != Some(inner.current_term) {
                tracing::debug!(
                    last_index,
                    last_term = ?last_term,
                    current_term = inner.current_term,
                    "Figure 8: 拒绝推进 commit_index（条目非 current_term，等 noop commit 间接推进）"
                );
                return;
            }
            if last_index > inner.commit_index {
                inner.commit_index = last_index;
                tracing::debug!(
                    commit_index = last_index,
                    ack_count,
                    majority,
                    "commitIndex 推进到多数派确认位置"
                );
            }
        }
    }

    // ─── Follower 侧：处理 AppendEntries ───

    /// 处理 Leader 发来的 AppendEntries 请求
    ///
    /// Follower 节点调用此方法响应 Leader 的复制请求。
    pub fn handle_append_entries(&self, request: AppendEntriesRequest) -> AppendEntriesResponse {
        let mut inner = self.inner.lock();

        // 1. 检查 term
        if request.term < inner.current_term {
            return AppendEntriesResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                success: false,
                match_index: inner.commit_index,
            };
        }

        // 2. 更新任期（如果 Leader 的 term 更高）
        let term_changed = if request.term > inner.current_term {
            inner.current_term = request.term;
            inner.voted_for = None;
            true
        } else {
            false
        };
        inner.role = NodeRole::Follower;
        inner.known_leader = Some(request.leader_id);

        // 🟠-3 修复：prevLogIndex/prevLogTerm 一致性检查。
        // 此前仅比较 index（prev_log_index <= commit_index），不查 term，导致日志分叉场景下
        // Follower 错误接受冲突条目。改为：
        // 1. prev_log_index == 0：Follower 空日志，视为匹配（Leader 从头开始重传）
        // 2. prev_log_index <= commit_index：已 commit 的条目 term 隐含匹配（Raft 保证已 commit 不可撤）
        // 3. prev_log_index > commit_index：必须查本地 term_for_index 与 request.prev_log_term 比较
        let prev_ok = Self::check_prev_log_match(
            request.prev_log_index,
            request.prev_log_term,
            inner.commit_index,
            inner.next_log_index,
            &self.log_store,
        );

        if term_changed {
            drop(inner);
            self.persist_state();
        } else {
            drop(inner);
        }

        // 3. 检查 prevLogIndex/prevLogTerm 匹配
        // 简化：如果 prev_log_index <= commit_index，视为匹配
        if !prev_ok {
            let inner = self.inner.lock();
            return AppendEntriesResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                success: false,
                match_index: inner.commit_index,
            };
        }

        // 4. 应用日志条目到状态机（锁已在步骤 2 释放）
        let match_index = if request.entries.is_empty() {
            // Heartbeat
            request.prev_log_index
        } else {
            // P1-1: 截断分叉后缀——若本地已有相同 index 但不同 term 的条目，
            // 从该 index 起截断（Raft Log Matching Property）。
            // 不截断会导致日志分叉不被修复 + 双重 apply。
            // 截断失败（🟠-17.9）时拒绝本次 AppendEntries。
            if let Some(resp) = self.truncate_divergent_entries(&request.entries, request.shard_id)
            {
                return resp;
            }

            // Follower 先持久化完整 Raft 日志（含 WalEntry 数据），再 Apply
            // Follower 必须同步 fsync（Raft 持久化承诺）
            self.persist_entries(&request.entries, true);

            if let Some(resp) = self.apply_entries_on_follower(&request.entries, request.shard_id) {
                return resp;
            }
            request
                .entries
                .last()
                .map(|e| e.index)
                .unwrap_or(request.prev_log_index)
        };

        // 5. 更新 commitIndex + next_log_index
        {
            let mut inner = self.inner.lock();
            if request.leader_commit > inner.commit_index {
                inner.commit_index = request.leader_commit.min(match_index);
            }
            // 内存模式（无 log_store）下，next_log_index 不由 persist_entries 更新，
            // 必须在此显式推进，否则后续 AppendEntries 的 prev_ok 检查
            // （prev_log_index < next_log_index）永远失败 → 必须重试。
            if match_index >= inner.next_log_index {
                inner.next_log_index = match_index + 1;
            }
        }

        AppendEntriesResponse {
            shard_id: request.shard_id,
            term: self.inner.lock().current_term,
            success: true,
            match_index,
        }
    }

    /// P1-1: 截断分叉后缀——若本地已有相同 index 但不同 term 的条目，
    /// 从该 index 起截断（Raft Log Matching Property）。
    ///
    /// 截断失败（🟠-17.9）时返回 `Some(拒绝响应)`，调用方应直接 return；
    /// 否则返回 `None`（继续 persist_entries + apply）。
    fn truncate_divergent_entries(
        &self,
        entries: &[RaftLogEntry],
        shard_id: u32,
    ) -> Option<AppendEntriesResponse> {
        let store = self.log_store.as_ref()?;
        for entry in entries {
            let existing_term = store.lock().term_for_index(entry.index);
            if let Some(existing_term) = existing_term
                && existing_term != entry.term
            {
                tracing::warn!(
                    index = entry.index,
                    local_term = existing_term,
                    leader_term = entry.term,
                    "日志分叉：截断从 index {} 开始的冲突条目",
                    entry.index
                );
                if let Err(e) = store.lock().truncate(entry.index) {
                    tracing::error!(error = %e, "截断分叉日志失败");
                    // 🟠-17.9 修复：truncate 失败时拒绝本次 AppendEntries。
                    // 原实现只 break 循环但继续 persist_entries+apply——新条目
                    // 追加到未被截断的旧分叉后缀之上→日志破裂。
                    return Some(AppendEntriesResponse {
                        shard_id,
                        term: self.inner.lock().current_term,
                        success: false,
                        match_index: 0,
                    });
                }
                break; // truncate 已删掉该 index 及之后全部
            }
        }
        None
    }

    /// Follower 端顺序 Apply 一批条目。
    ///
    /// 任一条目 Apply 失败时返回 `Some(拒绝响应)`，调用方应直接 return；
    /// 全部成功返回 `None`。
    fn apply_entries_on_follower(
        &self,
        entries: &[RaftLogEntry],
        shard_id: u32,
    ) -> Option<AppendEntriesResponse> {
        for entry in entries {
            if let Err(e) = self.state_machine.apply(entry) {
                tracing::error!(
                    error = %e,
                    index = entry.index,
                    "Follower Apply 失败"
                );
                return Some(AppendEntriesResponse {
                    shard_id,
                    term: self.inner.lock().current_term,
                    success: false,
                    match_index: 0,
                });
            }
        }
        None
    }

    /// 🟠-3: prevLogIndex/prevLogTerm 一致性检查（纯函数，避免持锁嵌套）。
    ///
    /// 规则：
    /// 1. prev_log_index == 0：Follower 空日志，视为匹配（Leader 从头开始重传）
    /// 2. prev_log_index <= commit_index：已 commit 的条目 term 隐含匹配（Raft 保证已 commit 不可撤）
    /// 3. prev_log_index > commit_index：查本地 term_for_index 与 prev_log_term 比较；
    ///    无 log_store（纯内存模式）则用 next_log_index 判定（按顺序 apply 保证 index 连续）。
    fn check_prev_log_match(
        prev_log_index: u64,
        prev_log_term: u64,
        commit_index: u64,
        next_log_index: u64,
        log_store: &Option<Mutex<super::raft_log::RaftLogStore>>,
    ) -> bool {
        // prev_log_index == 0（首条日志）或已 commit 的日志必然匹配
        if prev_log_index == 0 || prev_log_index <= commit_index {
            true
        } else if let Some(store) = log_store {
            match store.lock().term_for_index(prev_log_index) {
                Some(local_term) => local_term == prev_log_term,
                None => false,
            }
        } else {
            // 无 log_store（纯内存模式）：用 next_log_index 判定——
            // next_log_index 是下一个预期 index，若 prev_log_index < next_log_index
            // 说明该位置已被此前 AppendEntries 填充（内存模式按顺序 apply，
            // 不保留 term 历史但保证 index 连续）。term 匹配性由 Leader 的
            // current_term 保守保证（内存模式 batch 全用 current_term 构造）。
            prev_log_index < next_log_index
        }
    }

    /// 获取复制统计信息
    pub fn stats(&self) -> ReplicationStats {
        let inner = self.inner.lock();
        ReplicationStats {
            role: inner.role,
            current_term: inner.current_term,
            commit_index: inner.commit_index,
            next_log_index: inner.next_log_index,
            match_index: inner.match_index.clone(),
            is_single_node: self.is_single_node(),
        }
    }

    // ─── 选举支持方法（供 ElectionManager 调用）───

    /// 变为 Candidate，自增 term
    ///
    /// 🔴-1 修复（batch 07 审计）：更新 `current_term` + `voted_for` 后立即
    /// `persist_state()`。若节点在此后 crash，重启会丢失本轮投票记录——
    /// 两个候选人各自只拿到 1 票（自己），但都以为已有 1/2 票，可能同时认为
    /// 自己当选，违反 Raft 最多一个 Leader 的保证。
    pub fn become_candidate(&self, new_term: u64) {
        let mut inner = self.inner.lock();
        inner.current_term = new_term;
        inner.role = NodeRole::Candidate;
        inner.voted_for = Some(self.config.read().local_id); // 投自己
        inner.known_leader = None;
        drop(inner);
        self.persist_state();
    }

    /// 变为 Leader
    pub fn become_leader(&self, term: u64) {
        let mut inner = self.inner.lock();
        inner.current_term = term;
        inner.role = NodeRole::Leader;
        inner.known_leader = Some(self.config.read().local_id);
        // 重置所有 Follower 的 next_index 到 next_log_index
        let next = inner.next_log_index;
        for ni in inner.next_index.values_mut() {
            *ni = next;
        }
        drop(inner);
        self.persist_state();

        // P0-2 Figure 8: 新 Leader 追加一条本 term 的 noop entry。
        // Raft 论文 Figure 8 指出：Leader 不能用旧 term 的条目直接 commit。
        // 新 Leader 必须先 commit 一条本 term 的 noop，establish authority 后才能
        // 安全推进 commit_index 到旧 term 条目。noop 用 Checkpoint+空data占位（不改结构体）。
        let noop_index = {
            let mut inner = self.inner.lock();
            let idx = inner.next_log_index;
            inner.next_log_index += 1;
            idx
        };
        let noop = RaftLogEntry {
            term,
            index: noop_index,
            wal_entry: crate::storage::wal::WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Checkpoint,
                String::new(),
                0,
                Vec::new(),
            ),
            membership: None,
        };
        // 🔴-17.2 修复：noop 持久化后立即复制到 Followers + 推进 commit_index。
        // 原 noop 仅本地持久化，不调 replicate_to_followers——若 Leader 在下一个心跳
        // 间隔内崩溃，noop 永未复制/未 commit。虽然 advance_commit_index_multi 的
        // term 门禁已防住 Figure 8 的 commit 越权，但缩短这个窗口可避免新 Leader
        // 上任后长时间无法 commit 任何写入（必须等下次心跳往返）。
        // noop 复制失败不 fatal——下个心跳会补发（noop 已在 Leader 日志里，
        // replicate_to_followers 按 next_index 发，未 ACK 的 Follower 下次重试）。
        let entries = vec![noop];
        self.persist_entries(&entries, true);
        tracing::info!(term, noop_index, "新 Leader 追加 Figure 8 noop entry");
        if let Ok(acked_count) = self.replicate_to_followers(term, &entries, AckLevel::Majority) {
            self.update_match_index(&entries);
            self.advance_commit_index_multi(noop_index, acked_count);
        }
    }

    /// 退回 Follower（收到更高 term 的消息）
    pub fn step_down_to_follower(&self, new_term: u64) {
        let mut inner = self.inner.lock();
        if new_term > inner.current_term {
            inner.current_term = new_term;
            inner.voted_for = None;
        }
        inner.role = NodeRole::Follower;
        drop(inner);
        self.persist_state();
    }

    /// 尝试投票给某候选人（Raft restriction: one vote per term）
    ///
    /// 返回是否投票成功。
    /// 尝试投票（Raft §5.4.1 Election Restriction）。
    ///
    /// 除了 term + voted_for 检查，还必须校验候选人的日志至少与本机一样新：
    /// 先比 last_log_term（大则更新），term 相同再比 last_log_index。
    /// 日志更旧的候选人不能当选——否则会覆盖已 commit 的数据。
    pub fn try_vote(
        &self,
        candidate: NodeId,
        term: u64,
        cand_last_index: u64,
        cand_last_term: u64,
    ) -> bool {
        let mut inner = self.inner.lock();
        // 只在 term >= current_term 时才考虑
        if term < inner.current_term {
            return false;
        }

        // Election Restriction：候选人的日志至少与本机一样新
        //
        // 关键：必须在更新 current_term 之前捕获 my_last_term，
        // 否则更新后的 current_term 会变成 candidate_term，
        // 导致 memory 模式下 my_last_term 被高估 → 错误拒绝合法候选人。
        let my_last_index = inner.next_log_index.saturating_sub(1);
        let my_last_term = if let Some(ref store) = self.log_store {
            store.lock().term_for_index(my_last_index).unwrap_or(0)
        } else {
            // 无 log_store（纯内存模式）：本机日志条目全由此前收到的
            // AppendEntries 带入（其 term ≤ 更新前的 current_term），
            // 用更新前的 current_term 作保守上界。
            inner.current_term
        };

        // 更新任期（如果 Leader 的 term 更高）—— 在捕获 my_last_term 之后
        if term > inner.current_term {
            inner.current_term = term;
            inner.voted_for = None;
            inner.role = NodeRole::Follower;
            // 🔴-2 修复（batch 07 审计）：term 更新后立即持久化。
            // 若后续 log_up_to_date 检查失败提前返回 false，或 voted_for 检查失败，
            // 此处的 term 提升不会被 persist_state() 覆盖（后者仅在 granted=true 时调用）。
            // 不持久化的后果：crash 后重启的节点 term 回退到旧值，可能接受过时 Leader
            // 的 AppendEntries（该 Leader 已在本更高 term 当选，其旧 term 条目应被拒绝）。
            drop(inner);
            self.persist_state();
            inner = self.inner.lock(); // persist_state 释放了锁，重新获取以继续 voted_for 检查
        }

        let log_up_to_date = (cand_last_term, cand_last_index) >= (my_last_term, my_last_index);
        if !log_up_to_date {
            tracing::warn!(
                candidate = ?candidate,
                cand_last_term,
                cand_last_index,
                my_last_term,
                my_last_index,
                "Election Restriction: 候选人日志更旧，拒绝投票"
            );
            return false;
        }

        let granted = match inner.voted_for {
            None => {
                inner.voted_for = Some(candidate);
                true
            }
            Some(id) if id == candidate => true, // 已投给同一人
            _ => false,
        };
        drop(inner);
        if granted {
            self.persist_state();
        }
        granted
    }

    /// P3 Pre-Vote: 预投票检查——只判断"会不会投"，不改任何状态（voted_for/term/role 不变）。
    /// 防止 disruptive server：被分区的节点恢复后高 term 打断正常集群。
    /// 返回 true = "如果你正式选举我会投你"。
    pub fn pre_vote(&self, term: u64, cand_last_index: u64, cand_last_term: u64) -> bool {
        let inner = self.inner.lock();
        // 条件1: term >= current_term（但不像 try_vote 那样更新 current_term）
        if term < inner.current_term {
            return false;
        }
        // 条件2: Election Restriction（日志至少一样新）
        let my_last_index = inner.next_log_index.saturating_sub(1);
        let my_last_term = if let Some(ref store) = self.log_store {
            store.lock().term_for_index(my_last_index).unwrap_or(0)
        } else {
            inner.current_term
        };
        let log_ok = (cand_last_term, cand_last_index) >= (my_last_term, my_last_index);
        if !log_ok {
            return false;
        }
        // 条件3: 本节点认为当前 Leader 还活着（heartbeat 在窗口内）→ 拒绝 pre-vote
        // 如果 Leader 还活着，不需要重新选举
        // （简化检查：role 不是 Leader 时即可能同意；Leader 自己不会同意别人的 pre-vote）
        inner.role != NodeRole::Leader
    }

    /// 广播 RequestVote，返回收到的同意票数（含自己）
    pub fn broadcast_request_vote(&self, request: &super::transport::RequestVoteRequest) -> usize {
        if self.is_single_node() {
            return 1; // 只有自己
        }

        let local_id = self.config.read().local_id;
        let peers: Vec<NodeId> = self
            .config
            .read()
            .nodes
            .iter()
            .filter(move |n| n.id != local_id)
            .map(|n| n.id)
            .collect();

        let mut votes = 1; // 自己投自己
        for peer_id in &peers {
            match self.transport.request_vote(*peer_id, request.clone()) {
                Ok(resp) => {
                    if resp.vote_granted {
                        votes += 1;
                    }
                    // 如果收到更高 term，step down
                    if resp.term > self.inner.lock().current_term {
                        self.step_down_to_follower(resp.term);
                    }
                }
                Err(e) => {
                    tracing::warn!(peer = %peer_id, error = %e, "RequestVote 失败");
                }
            }
        }
        votes
    }

    /// 发送 heartbeat（Leader 定期调用）
    ///
    /// 返回是否成功发送给多数派。
    pub fn send_heartbeat(&self) -> Result<usize, TransportError> {
        if self.is_single_node() {
            return Ok(1);
        }

        let (term, leader_id, commit_index, next_index) = {
            let inner = self.inner.lock();
            (
                inner.current_term,
                self.config.read().local_id,
                inner.commit_index,
                inner.next_log_index,
            )
        };

        let local_id = self.config.read().local_id;
        let peers: Vec<NodeId> = self
            .config
            .read()
            .nodes
            .iter()
            .filter(move |n| n.id != local_id)
            .map(|n| n.id)
            .collect();

        let mut ack_count = 1; // 自己算一票
        // 🟠-17.10 修复：prev_log_term 应从本地日志查真实值，不是填当前 term。
        // 与 replicate_to_followers 一致：用 term_for_index(prev_log_index)。
        // 原实现填 term（当前任期）→ Follower handle_append_entries 仍校验 prevLogTerm
        // （L1113），分叉节点可能错误接受心跳 → 压制合法选举。
        let prev_log_index = next_index.saturating_sub(1);
        let prev_log_term = if prev_log_index == 0 {
            0
        } else if let Some(ref store) = self.log_store {
            store.lock().term_for_index(prev_log_index).unwrap_or(term)
        } else {
            term // 无 log_store（纯内存模式）：回退到原简化假设
        };
        let request = AppendEntriesRequest {
            shard_id: self.shard_id.0,
            term,
            leader_id,
            prev_log_index,
            prev_log_term,
            entries: Vec::new(), // 空 entries = heartbeat
            leader_commit: commit_index,
            // 搭载 Leader HLC 时间戳，供 Follower 时钟对齐
            leader_hlc_ts: self.hlc.now().encode(),
        };

        for peer_id in &peers {
            match self.transport.append_entries(*peer_id, request.clone()) {
                Ok(resp) => {
                    if resp.success {
                        ack_count += 1;
                    }
                }
                Err(e) => {
                    tracing::trace!(peer = %peer_id, error = %e, "heartbeat 失败");
                }
            }
        }

        Ok(ack_count)
    }
}

/// 复制统计信息
#[derive(Debug, Clone)]
pub struct ReplicationStats {
    pub role: NodeRole,
    pub current_term: u64,
    pub commit_index: u64,
    pub next_log_index: u64,
    pub match_index: std::collections::HashMap<NodeId, u64>,
    pub is_single_node: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::PassthroughTransport;
    use crate::storage::pks_backend::StorageBackend;
    use crate::storage::wal::WalOpType;

    fn make_coordinator_single() -> ReplicationCoordinator {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        // 注意：这里用 PksDbStateMachine，但需要一个真实的 storage
        // 测试中使用 mock storage
        // 为了简化测试，我们直接构造一个最小的协调器
        ReplicationCoordinator::new(
            config,
            transport,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
        )
    }

    // 简化 mock storage（与 state_machine.rs 中的 MockStorage 类似）
    struct MockStorage;

    impl StorageBackend for MockStorage {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _path: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _: &crate::entity::EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            _: &str,
            _: i64,
            _: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {
            Ok(None)
        }
        fn update_binary(
            &self,
            _: &str,
            _: i64,
            _: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _: &str,
            _: i64,
            _: std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn update_atomic(
            &self,
            _: &str,
            _: i64,
            _: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {
            Ok(())
        }
        fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan(&self, _: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_projected(
            &self,
            _: &str,
            _: &[String],
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_filtered(
            &self,
            _: &str,
            _: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_range(
            &self,
            _: &str,
            _: i64,
            _: i64,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn count(&self, _: &str) -> PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
            Ok(crate::storage::pks_backend::Transaction {
                txn_id: String::new(),
                status: crate::storage::pks_backend::TransactionStatus::Active,
                snapshot: std::collections::HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            })
        }
        fn commit(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
    }

    #[test]
    fn single_node_replicate_batch() {
        let coord = make_coordinator_single();
        assert!(coord.is_leader());
        assert!(coord.is_single_node());

        let entries = vec![
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "users".into(),
                1,
                vec![1],
            ),
            WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "users".into(),
                2,
                vec![2],
            ),
            WalEntry::new(
                WalLsn(3),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "users".into(),
                3,
                vec![3],
            ),
        ];

        let result = coord.replicate_batch(entries, AckLevel::Majority).unwrap();

        assert_eq!(result.len(), 3);
        // index 从 1 开始连续递增
        assert_eq!(result[0].1, 1);
        assert_eq!(result[1].1, 2);
        assert_eq!(result[2].1, 3);

        // commit_index 应推进到最后一条
        assert_eq!(coord.commit_index(), 3);
    }

    #[test]
    fn single_node_empty_batch() {
        let coord = make_coordinator_single();
        let result = coord
            .replicate_batch(Vec::new(), AckLevel::Majority)
            .unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn single_node_index_monotonic() {
        let coord = make_coordinator_single();

        let batch1 = vec![WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        )];
        let batch2 = vec![WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![],
        )];

        let r1 = coord.replicate_batch(batch1, AckLevel::Majority).unwrap();
        let r2 = coord.replicate_batch(batch2, AckLevel::Majority).unwrap();

        assert!(r2[0].1 > r1[0].1, "index 必须单调递增");
    }

    // ─── P1+: 崩溃恢复测试 ──────────────────────────────────────────────

    /// 崩溃恢复：写入 fsync 后崩溃，重启后从 raft_log.dat 完整恢复
    ///
    /// 模拟场景：
    /// 1. Leader 写 5 条 entry 到 raft_log.dat 并 fsync
    /// 2. 断电（drop coordinator，模拟进程崩溃）
    /// 3. 重启，重新打开同一个 raft_log.dat
    /// 4. 调用 recover_from_log_store() 重放
    /// 5. 验证：5 条 entry 完整恢复，next_log_index 正确
    #[test]
    fn crash_recovery_after_fsync_recovers_all_entries() {
        use crate::distributed::raft_log::RaftLogStore;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();

        // ─── Phase 1：写入 + fsync + "崩溃" ───
        let log_store = RaftLogStore::open(dir.path()).unwrap();
        let coord1 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store),
            None,
        );

        // 写入 5 条 entry
        let entries: Vec<WalEntry> = (1..=5u64)
            .map(|i| {
                WalEntry::new(
                    WalLsn(i),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    format!("table_{}", i),
                    (i * 100) as i64,
                    vec![i as u8, (i * 2) as u8, (i * 3) as u8],
                )
            })
            .collect();
        coord1.replicate_batch(entries, AckLevel::Majority).unwrap();

        // "崩溃"：直接 drop（RaftLogStore::drop 会等 fsync 线程退出，做最后 fsync）
        drop(coord1);

        // ─── Phase 2：重启 + 恢复 ───
        let log_store2 = RaftLogStore::open(dir.path()).unwrap();
        let coord2 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store2),
            None,
        );

        // 从 raft_log.dat 恢复
        let applied = coord2.recover_from_log_store();

        // 验证：5 条全部恢复
        assert_eq!(applied, 5, "应恢复 5 条 entry");
        // 单节点模式 term 保持 0（未经过选举），日志中 term 也是 0
        assert_eq!(coord2.current_term(), 0, "单节点 term 为 0");
        assert_eq!(coord2.commit_index(), 5, "commit_index 应为 5");
        assert_eq!(
            coord2.inner.lock().next_log_index,
            6,
            "next_log_index 应为 6"
        );
    }

    /// 崩溃恢复：幂等性测试
    ///
    /// 同一条 entry 重放多次不会产生副作用（由 PksDbStateMachine 的 applied_index 保护）
    #[test]
    fn crash_recovery_is_idempotent() {
        use crate::distributed::raft_log::RaftLogStore;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let log_store = RaftLogStore::open(dir.path()).unwrap();

        let coord = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store),
            None,
        );

        // 写入 3 条
        let entries: Vec<WalEntry> = (1..=3u64)
            .map(|i| {
                WalEntry::new(
                    WalLsn(i),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "test_table".to_string(),
                    (i * 10) as i64,
                    vec![i as u8],
                )
            })
            .collect();
        coord.replicate_batch(entries, AckLevel::Majority).unwrap();

        // 第一次恢复（应全部 Apply）
        let applied1 = coord.recover_from_log_store();
        assert_eq!(applied1, 0, "已 Apply 的条目不应重复计数");

        // 第二次恢复（幂等：不应再次 Apply）
        let applied2 = coord.recover_from_log_store();
        assert_eq!(applied2, 0, "幂等：第二次恢复应跳过已 Apply 条目");
    }

    /// 单节点也走 Raft：验证 next_index 正确递增
    ///
    /// 这是「单节点是分布式特例」的核心验证：1 个节点也走完整 Raft 日志路径
    #[test]
    fn single_node_uses_raft_log_persistence() {
        use crate::distributed::raft_log::RaftLogStore;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let log_store = RaftLogStore::open(dir.path()).unwrap();

        let coord = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store),
            None,
        );

        // 单节点写入 2 批
        let batch1 = vec![WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "users".to_string(),
            1,
            vec![1, 2, 3],
        )];
        let batch2 = vec![WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "orders".to_string(),
            2,
            vec![4, 5, 6],
        )];

        let r1 = coord.replicate_batch(batch1, AckLevel::Majority).unwrap();
        let r2 = coord.replicate_batch(batch2, AckLevel::Majority).unwrap();

        // 验证 index 单调递增（Raft log 顺序保证）
        assert_eq!(r1[0].1, 1, "第一批 index = 1");
        assert_eq!(r2[0].1, 2, "第二批 index = 2");
        assert!(coord.is_leader(), "单节点应为 Leader");
        assert_eq!(coord.commit_index(), 2, "单节点 commit_index 应推进到 2");
    }

    // ─── C1: 幻影数据过滤测试 ────────────────────────────────────────────

    /// C1 回归测试：崩溃恢复必须跳过未提交事务的数据变更。
    ///
    /// 场景：
    /// 1. 事务 A（txn_id=100）：Begin + Insert + Commit  → 已提交，恢复后必须 Apply
    /// 2. 事务 B（txn_id=200）：Begin + Insert（无 Commit）→ 未提交，恢复后必须跳过
    /// 3. 事务 C（txn_id=300）：Begin + Insert + Abort    → 显式回滚，恢复后必须跳过
    /// 4. 系统操作（txn_id=0）：Insert                   → 非事务性，恢复后必须 Apply
    ///
    /// 共 8 条 entry。恢复时应 Apply：A 的 Insert(1) + C 的 Commit 不存在所以...
    /// 预期 Apply 数 = A_insert(1) + 系统op(1) + Begin/Commit/Abort 控制记录(4) = 6
    /// 预期跳过数 = B_insert(1) + C_insert(1) = 2（事务 B、C 的数据变更被过滤）
    #[test]
    fn crash_recovery_filters_uncommitted_transactions() {
        use crate::distributed::raft_log::RaftLogStore;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();

        // ─── Phase 1：写入 + fsync + "崩溃" ───
        let log_store = RaftLogStore::open(dir.path()).unwrap();
        let coord1 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store),
            None,
        );

        let entries = vec![
            // 事务 A（txn_id=100）：已提交
            WalEntry::new(
                WalLsn(1),
                TxnId(100),
                WalLsn(0),
                WalOpType::Begin,
                "t".into(),
                0,
                vec![],
            ),
            WalEntry::new(
                WalLsn(2),
                TxnId(100),
                WalLsn(1),
                WalOpType::Insert,
                "t".into(),
                10,
                vec![100],
            ),
            WalEntry::new(
                WalLsn(3),
                TxnId(100),
                WalLsn(2),
                WalOpType::Commit,
                "t".into(),
                0,
                vec![],
            ),
            // 事务 B（txn_id=200）：未提交（崩溃前未写 Commit）
            WalEntry::new(
                WalLsn(4),
                TxnId(200),
                WalLsn(0),
                WalOpType::Begin,
                "t".into(),
                0,
                vec![],
            ),
            WalEntry::new(
                WalLsn(5),
                TxnId(200),
                WalLsn(4),
                WalOpType::Insert,
                "t".into(),
                20,
                vec![200],
            ),
            // 事务 C（txn_id=300）：显式 Abort（Begin + Insert + Abort，无 Commit）
            WalEntry::new(
                WalLsn(6),
                TxnId(300),
                WalLsn(0),
                WalOpType::Begin,
                "t".into(),
                0,
                vec![],
            ),
            WalEntry::new(
                WalLsn(7),
                TxnId(300),
                WalLsn(6),
                WalOpType::Insert,
                "t".into(),
                30,
                vec![30],
            ),
            WalEntry::new(
                WalLsn(8),
                TxnId(300),
                WalLsn(7),
                WalOpType::Abort,
                "t".into(),
                0,
                vec![],
            ),
        ];
        coord1.replicate_batch(entries, AckLevel::Majority).unwrap();
        drop(coord1); // "崩溃"

        // ─── Phase 2：重启 + 恢复 ───
        let log_store2 = RaftLogStore::open(dir.path()).unwrap();
        let coord2 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store2),
            None,
        );

        let applied = coord2.recover_from_log_store();

        // 8 条 entry 中：
        //   跳过 = B_insert(1) + C_insert(1) = 2（未提交事务的数据变更）
        //   Apply = 8 - 2 = 6（含控制记录 Begin/Commit/Abort + A 的 Insert）
        assert_eq!(
            applied, 6,
            "应 Apply 6 条（8 总 - 2 未提交数据变更），实际 {}",
            applied
        );
        assert_eq!(
            coord2.inner.lock().next_log_index,
            9,
            "next_log_index 应为 9（所有 8 条都已 fsync）"
        );
    }

    /// C1 边界：txn_id=0 的系统操作（非事务性）不应被过滤。
    ///
    /// ColdBlockEviction 等系统操作用 txn_id=0，即使没有 Commit 也必须重放。
    #[test]
    fn crash_recovery_keeps_system_operations_txn_id_zero() {
        use crate::distributed::raft_log::RaftLogStore;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let log_store = RaftLogStore::open(dir.path()).unwrap();
        let coord1 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store),
            None,
        );

        // 3 条系统操作（txn_id=0），无 Commit
        let entries = vec![
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                1,
                vec![1],
            ),
            WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                2,
                vec![2],
            ),
            WalEntry::new(
                WalLsn(3),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "t".into(),
                3,
                vec![3],
            ),
        ];
        coord1.replicate_batch(entries, AckLevel::Majority).unwrap();
        drop(coord1);

        let log_store2 = RaftLogStore::open(dir.path()).unwrap();
        let coord2 = ReplicationCoordinator::with_persistence(
            ClusterConfig::single_node(),
            Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>,
            Arc::new(PksDbStateMachine::new(Arc::new(MockStorage))),
            Arc::new(HlcClock::new(NodeId::new(1))),
            Some(log_store2),
            None,
        );

        let applied = coord2.recover_from_log_store();
        // txn_id=0 不过滤，3 条全部 Apply
        assert_eq!(applied, 3, "txn_id=0 的系统操作不应被过滤");
    }
}
