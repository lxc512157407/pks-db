//! RPC 消息结构（自 transport.rs 1:1 下沉）：AppendEntries/RequestVote/InstallSnapshot/Reconcile。

//! 复制传输抽象 trait
//!
//! 遵循 [plans/分布式.md §四-4.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! `ReplicationTransport` 是 Raft 节点间通信的网络抽象层。具体实现可以是：
//! - gRPC (tonic) — 生产环境推荐
//! - 内存通道 — 单进程测试用
//! - 直接函数调用 — 单节点 passthrough
//!
//! 抽象层使得 Raft 逻辑与网络传输解耦，便于测试和替换。

use std::sync::Arc;
use std::time::Duration;

use super::super::types::{NodeId, RaftLogEntry};


/// AppendEntries RPC 请求
#[derive(Debug, Clone)]
pub struct AppendEntriesRequest {
    /// 分片 ID（Multi-Raft：每个 shard 独立 Raft 组；0 = 默认/单组兼容）
    pub shard_id: u32,
    /// Leader 的任期号
    pub term: u64,
    /// Leader ID
    pub leader_id: NodeId,
    /// 紧接新日志条目之前的日志 index（prevLogIndex）
    pub prev_log_index: u64,
    /// 紧接新日志条目之前的日志 term（prevLogTerm）
    pub prev_log_term: u64,
    /// 待复制的日志条目（可能为空 = heartbeat）
    pub entries: Vec<RaftLogEntry>,
    /// Leader 的 commitIndex
    pub leader_commit: u64,
    /// Leader 的 HLC 时间戳（用于 Follower 时钟对齐，0 = 未设置）
    ///
    /// 搭载在 heartbeat 中，避免额外 RPC。Follower 调用 `HlcClock::observe()` 对齐。
    pub leader_hlc_ts: u64,
}

/// AppendEntries RPC 响应
#[derive(Debug, Clone)]
pub struct AppendEntriesResponse {
    /// 分片 ID（回显请求的 shard_id）
    pub shard_id: u32,
    /// 响方的当前任期号（用于 Leader 发现自己已过时）
    pub term: u64,
    /// 是否成功（prevLogIndex/prevLogTerm 匹配）
    pub success: bool,
    /// 响应方的 commitIndex（用于 Leader 推进 commitIndex）
    pub match_index: u64,
}

/// RequestVote RPC 请求
#[derive(Debug, Clone)]
pub struct RequestVoteRequest {
    /// 分片 ID（Multi-Raft：每个 shard 独立选举）
    pub shard_id: u32,
    /// 候选人的任期号
    pub term: u64,
    /// 候选人 ID
    pub candidate_id: NodeId,
    /// 候选人最后一条日志的 index
    pub last_log_index: u64,
    /// 候选人最后一条日志的 term
    pub last_log_term: u64,
    /// P3 Pre-Vote: 是否预投票（不增 term、不改 voted_for、不 step down）
    pub pre_vote: bool,
}

/// RequestVote RPC 响应
#[derive(Debug, Clone)]
pub struct RequestVoteResponse {
    /// 分片 ID（回显请求的 shard_id）
    pub shard_id: u32,
    /// 响应方的当前任期号
    pub term: u64,
    /// 是否投票
    pub vote_granted: bool,
}

/// InstallSnapshot RPC 请求（日志压缩后新节点全量同步）
#[derive(Debug, Clone)]
pub struct InstallSnapshotRequest {
    /// 分片 ID（Multi-Raft：每个 shard 独立快照）
    pub shard_id: u32,
    /// Leader 的任期号
    pub term: u64,
    /// Leader ID
    pub leader_id: NodeId,
    /// 快照中包含的最后一条日志的 index
    pub last_included_index: u64,
    /// 快照中包含的最后一条日志的 term
    pub last_included_term: u64,
    /// 快照数据分片
    pub data: Vec<u8>,
    /// 是否为最后一个分片
    pub done: bool,
}

/// InstallSnapshot RPC 响应
#[derive(Debug, Clone)]
pub struct InstallSnapshotResponse {
    /// 分片 ID（回显请求的 shard_id）
    pub shard_id: u32,
    /// 响方的当前任期号
    pub term: u64,
    /// CR-2026-09-06-#4：快照安装是否成功。
    /// false = Follower 恢复状态机失败，Leader 应重试或告警。
    /// 兼容旧版未带此字段：默认 true（无此字段的旧节点视为成功）。
    pub install_ok: bool,
}

/// 对账探测请求（Leader → Follower，校验体系 ⑥ 区间摘要比对）
///
/// 与 AppendEntries 不同：不传日志本体，只请求 [start_index, end_index] 闭区间的
/// 链式摘要（`reconciliation::digest_entries`）。响应摘要与 Leader 本地计算不一致
/// = 该 Follower 日志区间分叉（静默损坏/位翻转/错位应用），触发对账告警。
#[derive(Debug, Clone)]
pub struct ReconcileRequest {
    pub shard_id: u32,
    pub term: u64,
    pub leader_id: NodeId,
    /// 区间起始 raft index（含）
    pub start_index: u64,
    /// 区间结束 raft index（含）
    pub end_index: u64,
}

/// 对账探测响应
#[derive(Debug, Clone)]
pub struct ReconcileResponse {
    pub shard_id: u32,
    pub term: u64,
    /// 实际计算的区间终点（Follower 日志短于请求区间时 < end_index，本身即分叉信号）
    pub end_index: u64,
    /// 区间链式摘要（32 字节，PKS-RECON-V1 域分隔种子）
    pub digest: [u8; 32],
    /// 区间条目数
    pub entry_count: u64,
}
