//! 分布式 proto 编解码域（proto.rs 目录化 1:1 下沉）。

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

mod raft;
mod rpc;
mod wal;

pub use raft::*;
pub use rpc::*;
pub use wal::*;
