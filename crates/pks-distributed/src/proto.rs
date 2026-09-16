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

// ── AppendEntries ───────────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Message)]
pub struct AppendEntriesRequestProto {
    #[prost(uint32, tag = "8")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    /// NodeId as u64
    #[prost(uint64, tag = "2")]
    pub leader_id: u64,
    #[prost(uint64, tag = "3")]
    pub prev_log_index: u64,
    #[prost(uint64, tag = "4")]
    pub prev_log_term: u64,
    #[prost(message, repeated, tag = "5")]
    pub entries: Vec<RaftLogEntryProto>,
    #[prost(uint64, tag = "6")]
    pub leader_commit: u64,
    /// Leader 的 HLC 时间戳
    #[prost(uint64, tag = "7")]
    pub leader_hlc_ts: u64,
}

impl From<&AppendEntriesRequest> for AppendEntriesRequestProto {
    fn from(r: &AppendEntriesRequest) -> Self {
        Self {
            shard_id: r.shard_id,
            term: r.term,
            leader_id: r.leader_id.0,
            prev_log_index: r.prev_log_index,
            prev_log_term: r.prev_log_term,
            entries: r.entries.iter().map(|e| e.into()).collect(),
            leader_commit: r.leader_commit,
            leader_hlc_ts: r.leader_hlc_ts,
        }
    }
}

impl TryFrom<AppendEntriesRequestProto> for AppendEntriesRequest {
    type Error = String;

    fn try_from(p: AppendEntriesRequestProto) -> Result<Self, Self::Error> {
        let mut entries = Vec::with_capacity(p.entries.len());
        for e in p.entries {
            entries.push(e.try_into()?);
        }
        Ok(Self {
            shard_id: p.shard_id,
            term: p.term,
            leader_id: NodeId(p.leader_id),
            prev_log_index: p.prev_log_index,
            prev_log_term: p.prev_log_term,
            entries,
            leader_commit: p.leader_commit,
            leader_hlc_ts: p.leader_hlc_ts,
        })
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct AppendEntriesResponseProto {
    #[prost(uint32, tag = "4")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    #[prost(bool, tag = "2")]
    pub success: bool,
    #[prost(uint64, tag = "3")]
    pub match_index: u64,
}

impl From<&AppendEntriesResponse> for AppendEntriesResponseProto {
    fn from(r: &AppendEntriesResponse) -> Self {
        Self {
            shard_id: r.shard_id,
            term: r.term,
            success: r.success,
            match_index: r.match_index,
        }
    }
}

impl From<AppendEntriesResponseProto> for AppendEntriesResponse {
    fn from(p: AppendEntriesResponseProto) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            success: p.success,
            match_index: p.match_index,
        }
    }
}

// ── RequestVote ─────────────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Message)]
pub struct RequestVoteRequestProto {
    #[prost(uint32, tag = "5")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    #[prost(uint64, tag = "2")]
    pub candidate_id: u64,
    #[prost(uint64, tag = "3")]
    pub last_log_index: u64,
    #[prost(uint64, tag = "4")]
    pub last_log_term: u64,
    #[prost(bool, tag = "6")]
    pub pre_vote: bool,
}

impl From<&RequestVoteRequest> for RequestVoteRequestProto {
    fn from(r: &RequestVoteRequest) -> Self {
        Self {
            shard_id: r.shard_id,
            term: r.term,
            candidate_id: r.candidate_id.0,
            last_log_index: r.last_log_index,
            last_log_term: r.last_log_term,
            pre_vote: r.pre_vote,
        }
    }
}

impl From<RequestVoteRequestProto> for RequestVoteRequest {
    fn from(p: RequestVoteRequestProto) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            candidate_id: NodeId(p.candidate_id),
            last_log_index: p.last_log_index,
            last_log_term: p.last_log_term,
            pre_vote: p.pre_vote,
        }
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct RequestVoteResponseProto {
    #[prost(uint32, tag = "3")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    #[prost(bool, tag = "2")]
    pub vote_granted: bool,
}

impl From<&RequestVoteResponse> for RequestVoteResponseProto {
    fn from(r: &RequestVoteResponse) -> Self {
        Self {
            shard_id: r.shard_id,
            term: r.term,
            vote_granted: r.vote_granted,
        }
    }
}

impl From<RequestVoteResponseProto> for RequestVoteResponse {
    fn from(p: RequestVoteResponseProto) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            vote_granted: p.vote_granted,
        }
    }
}

// ── InstallSnapshot ─────────────────────────────────────────────────────────────

#[derive(Clone, PartialEq, Message)]
pub struct InstallSnapshotRequestProto {
    #[prost(uint32, tag = "7")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    #[prost(uint64, tag = "2")]
    pub leader_id: u64,
    #[prost(uint64, tag = "3")]
    pub last_included_index: u64,
    #[prost(uint64, tag = "4")]
    pub last_included_term: u64,
    #[prost(bytes = "vec", tag = "5")]
    pub data: Vec<u8>,
    #[prost(bool, tag = "6")]
    pub done: bool,
}

impl From<&InstallSnapshotRequest> for InstallSnapshotRequestProto {
    fn from(r: &InstallSnapshotRequest) -> Self {
        Self {
            shard_id: r.shard_id,
            term: r.term,
            leader_id: r.leader_id.0,
            last_included_index: r.last_included_index,
            last_included_term: r.last_included_term,
            data: r.data.clone(),
            done: r.done,
        }
    }
}

impl From<InstallSnapshotRequestProto> for InstallSnapshotRequest {
    fn from(p: InstallSnapshotRequestProto) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            leader_id: NodeId(p.leader_id),
            last_included_index: p.last_included_index,
            last_included_term: p.last_included_term,
            data: p.data,
            done: p.done,
        }
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct InstallSnapshotResponseProto {
    #[prost(uint32, tag = "2")]
    pub shard_id: u32,
    #[prost(uint64, tag = "1")]
    pub term: u64,
    /// CR-2026-09-06-#4 / CR-2026-09-08-P1：快照安装是否成功（Follower 恢复状态机结果）。
    /// `Option` 区分两种"非 true"来源：`None` = 旧版 Follower 无 tag=3 字段（prost
    /// 解码缺失字段为 None）——旧版语义是"成功才回响应"，按 true 补齐，线上新旧
    /// 混布期间不会把旧版成功响应误判为失败造成无限重推；`Some(false)` = 新版
    /// Follower 显式报告安装失败，必须原样保留，Leader 侧据此不推进
    /// commit/next_index 并重推。（原裸 bool 实现把两者都补成 true，
    /// 新版失败信号在 gRPC 路径被掩蔽——保护分支成为死代码。）
    #[prost(bool, optional, tag = "3")]
    pub install_ok: Option<bool>,
}

impl From<&InstallSnapshotResponse> for InstallSnapshotResponseProto {
    fn from(p: &InstallSnapshotResponse) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            // CR-2026-09-08-P1：新版总是显式发送，接收方据此区分"新版失败"与"旧版缺字段"
            install_ok: Some(p.install_ok),
        }
    }
}

impl From<InstallSnapshotResponseProto> for InstallSnapshotResponse {
    fn from(p: InstallSnapshotResponseProto) -> Self {
        Self {
            shard_id: p.shard_id,
            term: p.term,
            // CR-2026-09-08-P1：None = 旧版缺失字段，按旧版"成功才回响应"语义补 true；
            // Some(false) = 新版显式失败，原样保留（原实现硬编码 true，掩蔽了新版失败信号）。
            install_ok: p.install_ok.unwrap_or(true),
        }
    }
}

// ── 测试 ────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(lsn: u64, key: i64) -> WalEntry {
        WalEntry {
            lsn: WalLsn(lsn),
            txn_id: TxnId(100),
            prev_lsn: WalLsn(lsn.saturating_sub(1)),
            op_type: WalOpType::Insert,
            table: "users".into(),
            key,
            data: vec![1, 2, 3],
            checksum: 0,
        }
    }

    #[test]
    fn wal_entry_roundtrip() {
        let e = make_entry(42, 7);
        let proto = WalEntryProto::from(&e);
        let bytes = proto.encode_to_vec();
        let decoded = WalEntryProto::decode(bytes.as_slice()).unwrap();
        let restored: WalEntry = decoded.try_into().unwrap();

        assert_eq!(restored.lsn, WalLsn(42));
        assert_eq!(restored.txn_id, TxnId(100));
        assert_eq!(restored.key, 7);
        assert_eq!(restored.data, vec![1, 2, 3]);
        assert_eq!(restored.table, "users");
    }

    #[test]
    fn append_entries_roundtrip() {
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 5,
            leader_id: NodeId(1),
            prev_log_index: 10,
            prev_log_term: 4,
            entries: vec![RaftLogEntry {
                term: 5,
                index: 11,
                wal_entry: make_entry(11, 1),
                membership: None,
            }],
            leader_commit: 8,
            leader_hlc_ts: 12345,
        };
        let proto = AppendEntriesRequestProto::from(&req);
        let bytes = proto.encode_to_vec();
        let decoded = AppendEntriesRequestProto::decode(bytes.as_slice()).unwrap();
        let restored: AppendEntriesRequest = decoded.try_into().unwrap();

        assert_eq!(restored.term, 5);
        assert_eq!(restored.leader_id.0, 1);
        assert_eq!(restored.prev_log_index, 10);
        assert_eq!(restored.leader_commit, 8);
        assert_eq!(restored.entries.len(), 1);
        assert_eq!(restored.entries[0].index, 11);
    }

    #[test]
    fn request_vote_roundtrip() {
        let req = RequestVoteRequest {
            shard_id: 0,
            term: 3,
            candidate_id: NodeId(2),
            last_log_index: 100,
            last_log_term: 2,
            pre_vote: false,
        };
        let proto = RequestVoteRequestProto::from(&req);
        let bytes = proto.encode_to_vec();
        let decoded = RequestVoteRequestProto::decode(bytes.as_slice()).unwrap();
        let restored: RequestVoteRequest = decoded.into();
        assert_eq!(restored.term, 3);
        assert_eq!(restored.candidate_id.0, 2);
    }

    #[test]
    fn vote_response_roundtrip() {
        let resp = RequestVoteResponse {
            shard_id: 0,
            term: 5,
            vote_granted: true,
        };
        let proto = RequestVoteResponseProto::from(&resp);
        let bytes = proto.encode_to_vec();
        let decoded = RequestVoteResponseProto::decode(bytes.as_slice()).unwrap();
        let restored: RequestVoteResponse = decoded.into();
        assert!(restored.vote_granted);
    }

    #[test]
    fn install_snapshot_roundtrip() {
        let req = InstallSnapshotRequest {
            shard_id: 0,
            term: 7,
            leader_id: NodeId(1),
            last_included_index: 100,
            last_included_term: 5,
            data: vec![0u8; 1024],
            done: true,
        };
        let proto = InstallSnapshotRequestProto::from(&req);
        let bytes = proto.encode_to_vec();
        let decoded = InstallSnapshotRequestProto::decode(bytes.as_slice()).unwrap();
        let restored: InstallSnapshotRequest = decoded.into();
        assert_eq!(restored.last_included_index, 100);
        assert_eq!(restored.data.len(), 1024);
        assert!(restored.done);
    }

    // CR-2026-09-08-P1：新版 Follower 显式报告安装失败，经真实线格式编解码后
    // 必须保留 false——原裸 bool 实现在此路径掩蔽为 true，Leader 重推保护成死代码。
    #[test]
    fn install_snapshot_response_false_survives_roundtrip() {
        let resp = InstallSnapshotResponse {
            shard_id: 1,
            term: 9,
            install_ok: false,
        };
        let proto = InstallSnapshotResponseProto::from(&resp);
        assert_eq!(proto.install_ok, Some(false));
        let bytes = proto.encode_to_vec();
        let decoded = InstallSnapshotResponseProto::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded.install_ok, Some(false));
        let restored: InstallSnapshotResponse = decoded.into();
        assert!(!restored.install_ok);
    }

    // CR-2026-09-08-P1：旧版 Follower 响应无 tag=3 字段（prost 解码为 None），
    // 按旧版"成功才回响应"语义补 true——新旧混布不误判。
    #[test]
    fn install_snapshot_response_legacy_missing_field_defaults_true() {
        let proto = InstallSnapshotResponseProto {
            shard_id: 1,
            term: 9,
            install_ok: None,
        };
        let bytes = proto.encode_to_vec();
        let decoded = InstallSnapshotResponseProto::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded.install_ok, None);
        let restored: InstallSnapshotResponse = decoded.into();
        assert!(restored.install_ok);
    }
}

#[cfg(all(test, feature = "distributed"))]
mod proto_roundtrip_tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalOpType};

    fn wal_entry() -> WalEntry {
        use pks_common::wal::WalLsn;
        WalEntry {
            lsn: WalLsn(100),
            txn_id: TxnId(777),
            prev_lsn: WalLsn(99),
            op_type: WalOpType::Insert,
            table: "t".to_string(),
            key: 7,
            data: vec![1, 2, 3],
            checksum: 42,
        }
    }

    #[test]
    fn wal_entry_proto_roundtrip() {
        let orig = wal_entry();
        let proto = WalEntryProto::from(&orig);
        let back: WalEntry = proto.try_into().expect("回转");
        assert_eq!(back.lsn, orig.lsn);
        assert_eq!(back.txn_id, orig.txn_id); // TxnId 数值型
        assert_eq!(back.table, orig.table);
        assert_eq!(back.key, orig.key);
        assert_eq!(back.data, orig.data);
        assert_eq!(back.op_type, orig.op_type);
    }

    #[test]
    fn raft_log_entry_proto_roundtrip() {
        let orig = crate::distributed::types::RaftLogEntry::new(3, 42, wal_entry());
        let proto = RaftLogEntryProto::from(&orig);
        let back: crate::distributed::types::RaftLogEntry = proto.try_into().expect("回转");
        assert_eq!(back.index, orig.index);
        assert_eq!(back.term, orig.term);
        assert_eq!(back.wal_entry.key, orig.wal_entry.key);
        assert!(back.membership.is_none(), "普通数据条目无成员变更");
    }

    #[test]
    fn prost_message_encode_decode_wire() {
        // prost Message trait：编码-解码 wire 兼容
        use prost::Message;
        let proto = WalEntryProto::from(&wal_entry());
        let mut buf = Vec::new();
        proto.encode(&mut buf).expect("encode");
        assert!(!buf.is_empty());
        let back = WalEntryProto::decode(buf.as_slice()).expect("decode");
        assert_eq!(back, proto, "wire 往返等值");
    }
}
