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

use super::types::{NodeId, RaftLogEntry};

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

/// 复制传输抽象 trait
///
/// Raft 协议的三个核心 RPC（AppendEntries / RequestVote / InstallSnapshot）通过此 trait 传输。
/// 具体实现负责序列化、网络传输、超时、重试。
///
/// # 线程安全
///
/// 实现必须是 `Send + Sync`，因为 Raft 逻辑会并发调用。
pub trait ReplicationTransport: Send + Sync {
    /// 发送 AppendEntries RPC（Leader → Follower）
    ///
    /// 超时由实现控制（建议 `election_timeout / 2`）。
    fn append_entries(
        &self,
        target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError>;

    /// 发送 RequestVote RPC（Candidate → 其他节点）
    fn request_vote(
        &self,
        target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError>;

    /// 发送 InstallSnapshot RPC（Leader → 落后的 Follower）
    fn install_snapshot(
        &self,
        target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError>;

    /// 发送对账探测 RPC（Leader → Follower）：请求区间链式摘要并比对。
    ///
    /// 默认不支持——旧传输实现（含 gRPC 生产传输，proto 面未扩）返回错误，
    /// `ReconciliationChecker` 将其归类为"不可达/不支持"，**不**误判为分叉。
    fn reconcile(
        &self,
        _target: NodeId,
        _request: ReconcileRequest,
    ) -> Result<ReconcileResponse, TransportError> {
        Err(TransportError::Other(
            "reconcile unsupported by this transport".into(),
        ))
    }

    /// 获取传输层统计信息（可选，用于监控）
    fn stats(&self) -> TransportStats {
        TransportStats::default()
    }
}

/// 传输层错误
#[derive(Debug, Clone)]
pub enum TransportError {
    /// 目标节点不可达
    Unreachable(NodeId),
    /// 超时
    Timeout(NodeId),
    /// 序列化/反序列化错误
    Serialization(String),
    /// 其他错误
    Other(String),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(id) => write!(f, "节点 {} 不可达", id),
            Self::Timeout(id) => write!(f, "节点 {} 超时", id),
            Self::Serialization(msg) => write!(f, "序列化错误: {}", msg),
            Self::Other(msg) => write!(f, "传输错误: {}", msg),
        }
    }
}

impl std::error::Error for TransportError {}

/// 传输层统计信息
#[derive(Debug, Clone, Default)]
pub struct TransportStats {
    /// 成功发送的 AppendEntries 次数
    pub append_entries_sent: u64,
    /// 成功发送的 RequestVote 次数
    pub request_vote_sent: u64,
    /// 失败次数
    pub failures: u64,
    /// 平均往返延迟（微秒）
    pub avg_rtt_us: u64,
}

// ────────────────────────────────────────────────────────────────────────────────
// 单节点 passthrough 实现（零开销）
// ────────────────────────────────────────────────────────────────────────────────

/// 单节点 passthrough 传输层
///
/// 当 `ClusterConfig::is_single_node()` 为 true 时使用。
/// 所有 RPC 调用直接返回成功（因为没有 Follower 需要复制）。
/// `append_entries` 返回 `success=true` + `match_index=request.entries.last().index`。
pub struct PassthroughTransport;

impl ReplicationTransport for PassthroughTransport {
    fn append_entries(
        &self,
        _target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError> {
        // 单节点模式：Leader = 自己，直接"确认"
        let match_index = request
            .entries
            .last()
            .map(|e| e.index)
            .unwrap_or(request.prev_log_index);
        Ok(AppendEntriesResponse {
            shard_id: request.shard_id,
            term: request.term,
            success: true,
            match_index,
        })
    }

    fn request_vote(
        &self,
        _target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError> {
        Ok(RequestVoteResponse {
            shard_id: request.shard_id,
            term: request.term,
            vote_granted: true,
        })
    }

    fn install_snapshot(
        &self,
        _target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError> {
        // 单节点模式：无远端 Follower，本地安装即完成 → install_ok 恒 true
        // （CR-#4 上帝视角复核：此语义正确，非硬编码谎言；多节点的真实
        // 安装结果由 grpc_transport → coordinator.handle_install_snapshot 返回）。
        Ok(InstallSnapshotResponse {
            shard_id: request.shard_id,
            term: request.term,
            install_ok: true,
        })
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 内存通道传输（测试用）
// ────────────────────────────────────────────────────────────────────────────────

/// 内存通道传输层（用于单进程多节点测试）
///
/// 通过 `crossbeam_channel` 连接同一进程内的多个"节点"，
/// 模拟网络传输但无实际 I/O 开销。
pub struct InMemoryTransport {
    /// 本节点 ID
    local_id: NodeId,
    /// 其他节点的传输引用（通过共享的 channel map）
    peers: Arc<parking_lot::RwLock<std::collections::HashMap<NodeId, PeerChannel>>>,
    /// RPC 超时
    rpc_timeout: Duration,
}

/// 对端通道（用于接收 RPC 请求）
struct PeerChannel {
    tx: crossbeam_channel::Sender<RpcMessage>,
}

/// 内存 RPC 消息
#[derive(Debug, Clone)]
pub enum RpcMessage {
    AppendEntries {
        request: AppendEntriesRequest,
        reply_tx: crossbeam_channel::Sender<Result<AppendEntriesResponse, TransportError>>,
    },
    RequestVote {
        request: RequestVoteRequest,
        reply_tx: crossbeam_channel::Sender<Result<RequestVoteResponse, TransportError>>,
    },
    InstallSnapshot {
        request: InstallSnapshotRequest,
        reply_tx: crossbeam_channel::Sender<Result<InstallSnapshotResponse, TransportError>>,
    },
    /// 对账探测（校验体系 ⑥）：测试侧从 receiver 循环里取请求、按自身日志副本
    /// 计算 `digest_entries` 后回包。
    Reconcile {
        request: ReconcileRequest,
        reply_tx: crossbeam_channel::Sender<Result<ReconcileResponse, TransportError>>,
    },
}

impl InMemoryTransport {
    /// 创建一对互联的内存传输层（用于 2 节点测试）
    pub fn new_pair(
        id_a: NodeId,
        id_b: NodeId,
    ) -> (
        Arc<Self>,
        Arc<Self>,
        crossbeam_channel::Receiver<RpcMessage>,
    ) {
        let (tx_b, rx_b) = crossbeam_channel::unbounded::<RpcMessage>();
        let peers_a = Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new()));
        peers_a.write().insert(id_b, PeerChannel { tx: tx_b });

        let transport_a = Arc::new(Self {
            local_id: id_a,
            peers: peers_a,
            rpc_timeout: Duration::from_secs(5),
        });

        // transport_b is a stub for testing — actual dual-channel setup is more complex
        let peers_b = Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new()));
        let transport_b = Arc::new(Self {
            local_id: id_b,
            peers: peers_b,
            rpc_timeout: Duration::from_secs(5),
        });

        (transport_a, transport_b, rx_b)
    }

    pub fn new(local_id: NodeId) -> Self {
        Self {
            local_id,
            peers: Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            rpc_timeout: Duration::from_secs(5),
        }
    }

    pub fn local_id(&self) -> NodeId {
        self.local_id
    }
}

impl ReplicationTransport for InMemoryTransport {
    fn append_entries(
        &self,
        target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError> {
        let peers = self.peers.read();
        let peer = peers
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;

        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        peer.tx
            .send(RpcMessage::AppendEntries { request, reply_tx })
            .map_err(|_| TransportError::Unreachable(target))?;

        reply_rx
            .recv_timeout(self.rpc_timeout)
            .map_err(|_| TransportError::Timeout(target))?
    }

    fn request_vote(
        &self,
        target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError> {
        let peers = self.peers.read();
        let peer = peers
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;

        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        peer.tx
            .send(RpcMessage::RequestVote { request, reply_tx })
            .map_err(|_| TransportError::Unreachable(target))?;

        reply_rx
            .recv_timeout(self.rpc_timeout)
            .map_err(|_| TransportError::Timeout(target))?
    }

    fn install_snapshot(
        &self,
        target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError> {
        let peers = self.peers.read();
        let peer = peers
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;

        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        peer.tx
            .send(RpcMessage::InstallSnapshot { request, reply_tx })
            .map_err(|_| TransportError::Unreachable(target))?;

        reply_rx
            .recv_timeout(self.rpc_timeout)
            .map_err(|_| TransportError::Timeout(target))?
    }

    fn reconcile(
        &self,
        target: NodeId,
        request: ReconcileRequest,
    ) -> Result<ReconcileResponse, TransportError> {
        let peers = self.peers.read();
        let peer = peers
            .get(&target)
            .ok_or(TransportError::Unreachable(target))?;

        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        peer.tx
            .send(RpcMessage::Reconcile { request, reply_tx })
            .map_err(|_| TransportError::Unreachable(target))?;

        reply_rx
            .recv_timeout(self.rpc_timeout)
            .map_err(|_| TransportError::Timeout(target))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    #[test]
    fn passthrough_append_entries_success() {
        let transport = PassthroughTransport;
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 1,
            leader_id: NodeId::new(1),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![RaftLogEntry::new(
                1,
                1,
                WalEntry::new(
                    WalLsn(1),
                    TxnId(0),
                    WalLsn(0),
                    WalOpType::Insert,
                    "test".into(),
                    1,
                    vec![1],
                ),
            )],
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp = transport.append_entries(NodeId::new(1), req).unwrap();
        assert!(resp.success);
        assert_eq!(resp.match_index, 1);
    }

    #[test]
    fn passthrough_request_vote_granted() {
        let transport = PassthroughTransport;
        let req = RequestVoteRequest {
            shard_id: 0,
            term: 1,
            candidate_id: NodeId::new(1),
            last_log_index: 0,
            last_log_term: 0,
            pre_vote: false,
        };
        let resp = transport.request_vote(NodeId::new(1), req).unwrap();
        assert!(resp.vote_granted);
    }

    #[test]
    fn in_memory_unreachable() {
        let transport = InMemoryTransport::new(NodeId::new(1));
        let result = transport.append_entries(
            NodeId::new(2),
            AppendEntriesRequest {
                shard_id: 0,
                term: 1,
                leader_id: NodeId::new(1),
                prev_log_index: 0,
                prev_log_term: 0,
                entries: vec![],
                leader_commit: 0,
                leader_hlc_ts: 0,
            },
        );
        assert!(matches!(result, Err(TransportError::Unreachable(_))));
    }
}
