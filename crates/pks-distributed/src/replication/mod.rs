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
    /// 最近一次「确认收到合法 Leader 消息」的单调时刻。
    ///
    /// `pre_vote()` 条件3 的时效锚点：距此未超过**最小选举超时**时，本节点认为
    /// Leader 仍活着，因而拒绝别人的 pre-vote（Raft 论文 §9.6 / Ongaro 博士论文
    /// 的 disruptive-server 防护）。
    ///
    /// 刷新点（三处，均代表「Leader 此刻确实可达」）：
    /// - `handle_append_entries`：term ≥ current_term 的合法 Leader 消息（含空心跳）；
    /// - `handle_install_snapshot`：合法快照安装（Leader 仍在）；
    /// - `become_leader`：本节点即 Leader。
    ///
    /// **为何必须放在协调器而非 ElectionManager**：`pre_vote()` 有两条调用路径——
    /// `ElectionManager::handle_request_vote`（进程内）与 `grpc_transport::server`
    /// （入站 RPC **直连协调器**，绕过 ElectionManager）。只有下沉到协调器才能覆盖两者。
    ///
    /// 不上盘、不跨重启保留：重启后为 `None` = 「尚未听到任何 Leader」→ 允许投票，
    /// 与修复前行为一致（保守方向：重启节点本就需重新同步，不应因旧时间戳拒票）。
    last_leader_contact: Option<std::time::Instant>,
    /// P0-D1：已 persist 但尚未 apply 的日志条目（按 index 升序，本地日志的
    /// 内存镜像）。apply 严格发生在 commit 判定**之后**（State Machine Safety）：
    /// - Leader：replicate_batch 将新批入队；majority 达成或 heartbeat 追认
    ///   commit 后，由 `apply_pending_upto` 按序消化（progress.rs）；
    /// - Follower：handle_append_entries persist 后入队，`leader_commit` 推进
    ///   后消化；
    /// - 条目 apply 成功即出队，稳态内存有界（≤ 在途未提交量）；
    ///   上限 `MAX_PENDING_APPLY`（progress.rs）对 LeaderOnly 长期不 commit
    ///   做背压（Phase-1 拒绝新写入）。
    /// 日志分叉截断（truncate_divergent_entries）与快照安装（InstallSnapshot）
    /// 必须同步清理本队列——队列是日志的镜像，日志截到哪队列清到哪。
    pending_apply: std::collections::VecDeque<RaftLogEntry>,
    /// P0-D1：本节点状态机已按序应用到的日志 index（`apply_pending_upto`
    /// 维护）。与 SM 内部 applied_indices（(index,term) 精确去重集）互补：
    /// 前者是顺序水位（O(1) 跳过已应用前缀 + 重传出队），后者兜乱序重放幂等。
    last_applied: u64,
}

mod accessors;
mod lifecycle;
mod membership;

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
