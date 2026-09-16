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
use super::transport::ReplicationTransport;
use super::types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry};
use crate::error::{PksError, PksResult};

mod election;
mod follower;
mod replicate;
mod snapshot;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod replicate_deep_tests;

// plan41 §11.19：failpoint 注入点验证（--test-threads=1，fail::cfg 是进程级注册表）
#[cfg(all(test, feature = "failpoints"))]
mod failpoint_tests;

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

    /// CR-2026-09-06-E1/E2：Leader 身份变化回调（选举计时器重置 + Leader 路由同步）。
    ///
    /// 背景（上线前 code review 🔴-1/🔴-2）：`ElectionManager::handle_leader_message`
    /// 与 `RemoteShardBackend::update_known_leader` 此前全仓零生产调用——gRPC 入站
    /// 直连 coordinator 绕过 ElectionManager，导致 Follower 选举计时器永不因心跳
    /// 重置（周期性选举颠簸）+ Leader 路由表永不更新（Follower 读写本地执行）。
    ///
    /// 接线方案：coordinator 在"接受合法 Leader 消息"（Follower 侧 handle_append_entries
    /// 的 term>=current 分支）与"角色切换"（become_leader/step_down）时触发本回调组。
    /// 用回调槽而非 Arc<ElectionManager> 反向引用，避免
    /// ElectionManager(强持有 coordinator) ↔ coordinator(强持有 ElectionManager)
    /// 的 Arc 循环——注册方持 Weak 或克隆所需状态。
    /// Vec 支持多订阅（选举层 + 路由层各注册一个）；空 = 未注册（测试/embedded 单机），
    /// 行为与修复前一致。
    #[allow(clippy::type_complexity)]
    leader_change_hooks: parking_lot::RwLock<Vec<Arc<dyn Fn(Option<NodeId>, u64) + Send + Sync>>>,

    /// CR-2026-09-08-P7：复制段串行化门——保证并发 `replicate_batch` 的
    /// AppendEntries 按日志序到达各 Follower。
    ///
    /// 背景：并发调用者各自在 inner.lock 下按序分配连续 index，但随后各自
    /// 并行直发——后一批可能先于前批到达 Follower，被 E4c 空洞防御
    /// （拒绝 first.index > prev_log_index + 1）拒绝，且 per-peer 降级重试
    /// 只重发本批条目、补不了"前驱缺失"，单次写即误报"未达多数派"（写入
    /// 本身安全，但客户端收到可避免的 Err）。生产攒批路径单线程串行调用
    /// replicate_batch，不受此门影响；此门只把并发调用方的复制段串行化
    /// （Raft 正确性优先于并发复制吞吐）。门内不重入、心跳路径不经过此门，
    /// 无死锁环。
    replication_gate: parking_lot::Mutex<()>,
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
    fn notify_leader_change(&self, leader: Option<NodeId>, term: u64) {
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
            return Err(PksError::Internal(
                "non-Leader node cannot propose membership change".into(),
            ));
        }

        {
            let config = self.config.read();
            if let Err(reason) = config.validate_membership_change(&change) {
                // CR-2026-09-06-E5b：区分"已收敛"与"真冲突"。
                // propose 失败重试场景（条目已持久化、复制超时返回 Err，但本地/部分
                // Follower 已 apply_membership_change）：再次 propose 同一 AddNode 会被
                // "node already exists"拒绝 → 变更永久卡死。幂等重入判定：
                // 同 id 且同地址的 Add = 已收敛，直接返回 Ok（无新日志需要提交）；
                // 其余拒绝语义不变。Remove 不需要此处理（config 已无该节点时
                // remove_node_by_id 在上游就返回 None/Err，到不了这里）。
                let already_converged = change.is_add()
                    && config
                        .nodes
                        .iter()
                        .any(|n| n.id == change.node.id && n.rpc_addr == change.node.rpc_addr)
                    && reason.contains("already exists");
                if already_converged {
                    tracing::info!(
                        node = %change.target_id(),
                        "成员变更幂等重入：节点已在集群配置中（此前 propose 已生效），跳过"
                    );
                    return Ok(());
                }
                return Err(PksError::Internal(format!(
                    "membership change validation failed: {}",
                    reason
                )));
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

        // 成员变更必须同步 fsync（Majority 级别）；持久化失败 = 该变更未落盘，
        // 不能继续复制/提交，否则崩溃后成员配置回退（脑裂风险）。
        self.persist_entries(std::slice::from_ref(&raft_entry), true)?;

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
                return Err(PksError::Internal(format!(
                    "membership change replication failed: {}",
                    e
                )));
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

    /// 当前投票对象（用于检测重复投票）
    pub fn voted_for(&self) -> Option<NodeId> {
        self.inner.lock().voted_for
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

    /// 从指定 index 起读本地日志条目（2026-09-05 对账钩子用）。
    /// 无持久日志存储时报错（纯内存模式无可对账）。
    pub fn recover_entries_from_index(
        &self,
        start_index: u64,
    ) -> crate::error::PksResult<Vec<RaftLogEntry>> {
        let store = self.log_store.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal("no persistent raft log store".to_string())
        })?;
        store.lock().recover_entries_from(start_index).map_err(|e| {
            crate::error::PksError::Internal(format!("raft log read failed: {e}"))
        })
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

    /// 当前集群拓扑快照（成员变更后的认知观测面）。
    ///
    /// E5 配套：三节点集群 E2E 需要断言"各节点对成员列表的认知一致"
    /// （防 majority 认知分裂），此前 config 字段无私有性必要的对外只读访问，
    /// 集成测试只能黑盒。返回克隆快照，不暴露锁。
    pub fn cluster_config(&self) -> ClusterConfig {
        self.config.read().clone()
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
}

/// 复制统计信息
#[derive(Debug, Clone)]
pub struct ReplicationStats {
    pub role: NodeRole,
    pub current_term: u64,
    pub commit_index: u64,
    pub next_log_index: u64,
    /// CR-2026-09-08-P8：快照边界（自上次快照以来已截断到的 index）。
    /// 自动 compaction 的判定依据应为"快照边界之后的日志量"
    /// （next_log_index - last_included_index），而非 next-commit（未提交
    /// 积压）——稳态下全部 Majority 提交后 next==commit，旧公式恒 0，
    /// 自动压缩永不触发 → raft_log 无界增长（正是该机制要防的问题）。
    /// 内存模式无 log_store，恒 0（内存模式本无日志可压）。
    pub last_included_index: u64,
    pub match_index: std::collections::HashMap<NodeId, u64>,
    pub is_single_node: bool,
}
