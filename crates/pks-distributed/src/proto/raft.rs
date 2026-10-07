//! Raft 日志与成员变更 proto（自 proto.rs 1:1 下沉）。

//! Raft RPC protobuf 消息定义（纯 Rust，prost derive 宏）
//!
//! 遵循 [plans/分布式.md §4.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//! 节点间通信走 gRPC/protobuf，不使用 JSON。
//!
//! ## 为什么 hand-write 而非 tonic-build
//!
//! 1. **零外部二进制依赖**：prost derive 宏纯 Rust，无需 protoc
//! 2. **构建速度**：纯宏展开，无 protoc 调用开销
//! 3. **可读性**：消息定义与 Rust struct 同源，无 .proto 维护

#![cfg(feature = "distributed")]

use prost::Message;

use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    RequestVoteRequest, RequestVoteResponse,
};
use crate::distributed::types::{NodeId, RaftLogEntry};
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use super::wal::{MembershipChangeProto, WalEntryProto};

#[derive(Clone, PartialEq, Message)]

pub struct RaftLogEntryProto {
    #[prost(uint64, tag = "1")]
    pub term: u64,
    #[prost(uint64, tag = "2")]
    pub index: u64,
    #[prost(message, tag = "3")]
    pub wal_entry: Option<WalEntryProto>,
    /// 成员变更载荷（普通条目为 None）
    #[prost(message, tag = "4")]
    pub membership: Option<MembershipChangeProto>,
}

impl From<&RaftLogEntry> for RaftLogEntryProto {
    fn from(e: &RaftLogEntry) -> Self {
        Self {
            term: e.term,
            index: e.index,
            wal_entry: Some((&e.wal_entry).into()),
            // CR-2026-09-06-MembershipWire：membership 随日志条目序列化
            membership: e.membership.as_ref().map(|m| MembershipChangeProto {
                kind: match m.kind {
                    crate::distributed::membership::MembershipChangeKind::AddNode => 0,
                    crate::distributed::membership::MembershipChangeKind::RemoveNode => 1,
                },
                node_id: m.node.id.0,
                rpc_addr: m.node.rpc_addr.to_string(),
                internal_addr: m
                    .node
                    .internal_addr
                    .map(|a| a.to_string())
                    .unwrap_or_default(),
                rack_id: m.node.rack_id.clone().unwrap_or_default(),
            }),
        }
    }
}

impl TryFrom<RaftLogEntryProto> for RaftLogEntry {
    type Error = String;

    fn try_from(p: RaftLogEntryProto) -> Result<Self, Self::Error> {
        let wal_entry = p
            .wal_entry
            .ok_or_else(|| "RaftLogEntryProto.wal_entry 为空".to_string())?;
        Ok(Self {
            term: p.term,
            index: p.index,
            // 线上 RaftLogEntryProto 不携带 shard（AppendEntriesRequestProto 在
            // 请求级携带 shard_id，TryFrom<AppendEntriesRequestProto> 逐条覆写；
            // 快照路径由 recover_from_log_store 按 coordinator shard 重打标）。
            shard_id: 0,
            wal_entry: wal_entry.try_into()?,
            // CR-2026-09-06-MembershipWire：解码侧还原 membership（旧版对端
            // 未编码此字段时为 None，普通条目语义不变；未知枚举值丢弃）。
            membership: p.membership.and_then(|m| {
                let kind = match m.kind {
                    0 => crate::distributed::membership::MembershipChangeKind::AddNode,
                    1 => crate::distributed::membership::MembershipChangeKind::RemoveNode,
                    _ => return None,
                };
                let rpc_addr: std::net::SocketAddr = m.rpc_addr.parse().ok()?;
                let internal_addr = if m.internal_addr.is_empty() {
                    None
                } else {
                    m.internal_addr.parse().ok()
                };
                let rack_id = if m.rack_id.is_empty() { None } else { Some(m.rack_id) };
                Some(crate::distributed::membership::MembershipChange {
                    kind,
                    node: crate::distributed::types::NodeAddr {
                        id: crate::distributed::types::NodeId(m.node_id),
                        rpc_addr,
                        internal_addr,
                        rack_id,
                    },
                })
            }),
        })
    }
}
