//! RPC 请求/响应 proto（自 proto.rs 1:1 下沉）：AppendEntries/RequestVote/InstallSnapshot。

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
use super::raft::RaftLogEntryProto;
use super::wal::WalEntryProto;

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
            let mut entry: RaftLogEntry = e.try_into()?;
            // Multi-Raft：条目的 shard 归属以请求级 shard_id 为准（RaftLogEntry
            // 自身的日志索引空间按 shard 独立，状态机 apply 去重依赖此字段）。
            entry.shard_id = p.shard_id as u64;
            entries.push(entry);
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
                shard_id: 0,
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
