//! ReplicationTransport trait（自 transport.rs 1:1 下沉）。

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
use super::stats::{TransportError, TransportStats};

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
