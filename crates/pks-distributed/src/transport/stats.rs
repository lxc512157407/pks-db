//! TransportError 与 TransportStats（自 transport.rs 1:1 下沉）。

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
use super::messages::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest,
    InstallSnapshotResponse, ReconcileRequest, ReconcileResponse,
    RequestVoteRequest, RequestVoteResponse,
};
use super::trait_def::ReplicationTransport;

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
