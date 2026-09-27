//! WAL 条目 proto（自 proto.rs 1:1 下沉）：WalEntryProto + From/TryFrom。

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


// ── WalEntry proto ──────────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Message)]
pub struct WalEntryProto {
    #[prost(uint64, tag = "1")]
    pub lsn: u64,
    #[prost(uint64, tag = "2")]
    pub txn_id: u64,
    #[prost(uint64, tag = "3")]
    pub prev_lsn: u64,
    /// 操作类型：Begin=0, Insert=1, Update=2, Delete=3, Commit=4, Checkpoint=5, CLR=6, Abort=7
    #[prost(uint32, tag = "4")]
    pub op_type: u32,
    #[prost(string, tag = "5")]
    pub table: String,
    #[prost(int64, tag = "6")]
    pub key: i64,
    #[prost(bytes = "vec", tag = "7")]
    pub data: Vec<u8>,
    #[prost(uint32, tag = "8")]
    pub checksum: u32,
}

impl From<&WalEntry> for WalEntryProto {
    fn from(e: &WalEntry) -> Self {
        Self {
            lsn: e.lsn.0,
            txn_id: e.txn_id.0,
            prev_lsn: e.prev_lsn.0,
            op_type: wal_op_type_to_u32(&e.op_type),
            table: e.table.clone(),
            key: e.key,
            data: e.data.clone(),
            checksum: e.checksum,
        }
    }
}

impl TryFrom<WalEntryProto> for WalEntry {
    type Error = String;

    fn try_from(p: WalEntryProto) -> Result<Self, Self::Error> {
        let op_type = u32_to_wal_op_type(p.op_type)
            .ok_or_else(|| format!("unknown WalOpType: {}", p.op_type))?;
        Ok(Self {
            lsn: WalLsn(p.lsn),
            txn_id: TxnId(p.txn_id),
            prev_lsn: WalLsn(p.prev_lsn),
            op_type,
            table: p.table,
            key: p.key,
            data: p.data,
            checksum: p.checksum,
        })
    }
}

fn wal_op_type_to_u32(op: &WalOpType) -> u32 {
    match op {
        WalOpType::Begin => 0,
        WalOpType::Insert => 1,
        WalOpType::Update => 2,
        WalOpType::Delete => 3,
        WalOpType::Commit => 4,
        WalOpType::Checkpoint => 5,
        WalOpType::CLR => 6,
        WalOpType::Abort => 7,
        WalOpType::CreateTable => 8,
        WalOpType::DropTable => 9,
        WalOpType::ColdBlockEviction => 10,
        WalOpType::ShardConfigChange => 11,
        WalOpType::CreateRole => 12,
        WalOpType::DropRole => 13,
        WalOpType::GrantPermission => 14,
        WalOpType::RevokePermission => 15,
    }
}

fn u32_to_wal_op_type(v: u32) -> Option<WalOpType> {
    match v {
        0 => Some(WalOpType::Begin),
        1 => Some(WalOpType::Insert),
        2 => Some(WalOpType::Update),
        3 => Some(WalOpType::Delete),
        4 => Some(WalOpType::Commit),
        5 => Some(WalOpType::Checkpoint),
        6 => Some(WalOpType::CLR),
        7 => Some(WalOpType::Abort),
        8 => Some(WalOpType::CreateTable),
        9 => Some(WalOpType::DropTable),
        10 => Some(WalOpType::ColdBlockEviction),
        11 => Some(WalOpType::ShardConfigChange),
        12 => Some(WalOpType::CreateRole),
        13 => Some(WalOpType::DropRole),
        14 => Some(WalOpType::GrantPermission),
        15 => Some(WalOpType::RevokePermission),
        _ => None,
    }
}

// ── RaftLogEntry proto ──────────────────────────────────────────────────────────

/// CR-2026-09-06-MembershipWire（三节点集群 E2E 发现的引擎 bug）：
/// 原实现 RaftLogEntry→Proto 时把 membership 字段直接丢弃（注释声称
/// "成员变更不走 protobuf 序列化（通过专用 RPC）"——但全仓不存在该专用
/// RPC）。E5 的 Follower 接线（收到 membership 条目即 apply）依赖
/// AppendEntries 携带此字段，真网络上到达 Follower 时恒为 None →
/// Leader 单方面切配置 → 成员变更后 majority 认知分裂。
/// 单测（integration_tests 内存直调）不经 proto 序列化，永远暴露不了。
#[derive(Clone, PartialEq, Message)]
pub struct MembershipChangeProto {
    /// 变更类型：0 = AddNode，1 = RemoveNode（枚举数值编码）
    #[prost(uint32, tag = "1")]
    pub kind: u32,
    /// 目标节点 ID
    #[prost(uint64, tag = "2")]
    pub node_id: u64,
    /// 目标节点 RPC 地址（host:port 文本编码）
    #[prost(string, tag = "3")]
    pub rpc_addr: String,
    /// 内部通信地址（可选）
    #[prost(string, tag = "4")]
    pub internal_addr: String,
    /// 机架 ID（可选）
    #[prost(string, tag = "5")]
    pub rack_id: String,
}
