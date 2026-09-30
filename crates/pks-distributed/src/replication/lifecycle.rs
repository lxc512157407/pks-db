//! 协调器构造 / 持久化 / leader 变更钩子（自 mod.rs 1:1 下沉）。

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::hlc::HlcClock;
use crate::state_machine::RaftStateMachine;
use crate::transport::ReplicationTransport;
use crate::types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry};
use crate::error::{PksError, PksResult};

use super::{RaftInner, ReplicationCoordinator};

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
        log_store: Option<crate::raft_log::RaftLogStore>,
        state_store: Option<crate::raft_log::RaftStateStore>,
    ) -> Self {
        Self::with_persistence_for_shard(
            crate::shard_router::ShardId::new(0),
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
        shard_id: crate::shard_router::ShardId,
        config: ClusterConfig,
        transport: Arc<dyn ReplicationTransport>,
        state_machine: Arc<dyn RaftStateMachine>,
        hlc: Arc<HlcClock>,
        log_store: Option<crate::raft_log::RaftLogStore>,
        state_store: Option<crate::raft_log::RaftStateStore>,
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
                    tracing::warn!(error = %e, "raft_state recovery failed; using defaults");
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
                // P3 Pre-Vote 条件3：启动时未知任何 Leader（无时效锚点）→ pre_vote 视为
                // 「无近期 Leader 接触」而允许投票，与修复前行为一致。
                last_leader_contact: None,
                // P0-D1：启动恢复态——SM 已重放到 sm_applied.index（WAL/日志重放），
                // commit_index 同源（恢复只重放已提交前缀），pending 队列从空开始。
                pending_apply: std::collections::VecDeque::new(),
                last_applied: sm_applied.index,
            }),
            leader_change_hooks: parking_lot::RwLock::new(Vec::new()),
            replication_gate: parking_lot::Mutex::new(()),
        }
    }

    /// CR-2026-09-06-E1/E2：注册 Leader 身份变化回调（可多订阅：选举层 + 路由层）。
    ///
    /// `(Some(leader_id), term)` = 确认了某 Leader（收到合法 AppendEntries 或
    /// 本节点当选）；`(None, term)` = 本节点 step down（退回 Follower、当前
    /// Leader 未知）。回调方应幂等（重复通知同值无副作用）。
    pub fn add_leader_change_hook(
        &self,
        hook: Arc<dyn Fn(Option<NodeId>, u64) + Send + Sync>,
    ) {
        self.leader_change_hooks.write().push(hook);
    }

    /// CR-2026-09-06-E1/E2：触发 Leader 变化回调组（内部）。
    ///
    /// 性能：心跳路径（每 ~100ms 每条）会走这里。优化——空 Vec 快路径，
    /// 不 clone 不分配；非空时单条 Arc clone（1-2 个订阅）成本 ~百 ns，
    /// 相对心跳间隔可忽略。
    pub(crate) fn notify_leader_change(&self, leader: Option<NodeId>, term: u64) {
        let guard = self.leader_change_hooks.read();
        if guard.is_empty() {
            return;
        }
        let hooks = guard.clone();
        drop(guard); // 回调内可能锁 ElectionManager 状态，不在读锁内执行（防死锁）
        for hook in hooks {
            hook(leader, term);
        }
    }

    /// 获取所属分片 ID
    pub fn shard_id(&self) -> crate::shard_router::ShardId {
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
                tracing::warn!(error = %e, "raft_state persistence failed");
            }
        }
    }

    /// 持久化完整的 Raft 日志条目（含 WalEntry 全部字段）
    ///
    /// - `wait_fsync = true`：同步等待 fsync 完成（AckLevel::Majority / Follower 必须同步）
    /// - `wait_fsync = false`：异步 fsync，立即返回（AckLevel::LeaderOnly 可异步）
    ///
    /// 返回 `Err` = 磁盘满/IO 错误，fsync 未完成——调用方必须把这次写视为失败
    /// （拒绝提交 / 拒绝 AppendEntries），否则已 ACK 的数据崩溃后不可恢复。
    pub fn persist_entries(&self, entries: &[RaftLogEntry], wait_fsync: bool) -> PksResult<()> {
        if let Some(ref store) = self.log_store {
            store
                .lock()
                .append_entries(entries, wait_fsync)
                .map_err(|e| PksError::Internal(format!("raft_log append/fsync failed: {e}")))?;
        }
        Ok(())
    }

    /// 从 raft_log.dat 恢复完整日志条目（崩溃恢复）
    ///
    /// Leader/Follower 重启后调用，重放未 Apply 的条目到状态机。
    pub fn recover_log_entries(&self) -> Vec<RaftLogEntry> {
        if let Some(ref store) = self.log_store {
            match store.lock().recover_all_entries() {
                Ok(entries) => {
                    tracing::info!(count = entries.len(), "log entries recovered from raft_log.dat");
                    entries
                }
                Err(e) => {
                    tracing::warn!(error = %e, "raft_log recovery failed; returning empty list");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    }

    // ─── P1-2: 成员变更（AddNode/RemoveNode 单步变更） ─────────────────────────
}
