//! PKS-DB 分布式层模块（Feature: `distributed`）
//!
//! 遵循 [plans/分布式.md](file:///f:/datachain/pks-db/plans/分布式.md) 设计文档。
//!
//! ## 架构定位
//!
//! 分布式能力是 `PksSqlRouter` 和 `DsqpExecutor` 的横向扩展，通过 `Arc<dyn StorageBackend>`
//! trait 替换实现透明化。统一日志流（Raft Log = WAL），不复双写。
//!
//! ## 模块结构
//!
//! - `types`: 核心类型（RaftLogEntry, AckLevel, NodeId, ReplicationConfig, ClusterConfig）
//! - `hlc`: HLC 混合逻辑时钟（去中心化全局时间戳）
//! - `transport`: 复制传输抽象 trait（`ReplicationTransport`）
//! - `state_machine`: Raft 状态机抽象（`RaftStateMachine`）
//! - `replication`: 复制协调器（接入 GroupCommitWal 攒批 → Raft Pipeline）
//!
//! ## 单节点模式
//!
//! 当 `ClusterConfig::nodes == 1` 时，复制层为 **passthrough**：
//! - 不启动 Raft 线程
//! - `Majority` 等价 `LeaderOnly`（多数派 = 自己）
//! - 零性能开销

pub mod election;
pub mod hlc;
pub mod membership;
pub mod remote_backend;
pub mod replication;
pub mod state_machine;
pub mod transport;
pub mod txn_id;
pub mod types;
pub mod wal_hook;

pub mod background;
pub mod leader_lease;
pub mod leader_redirect;
pub mod raft_log;
pub mod runtime;
pub mod snapshot;

#[cfg(feature = "distributed-grpc")]
pub mod proto;

#[cfg(feature = "distributed-grpc")]
pub mod grpc_transport;

#[cfg(feature = "distributed-grpc")]
pub mod grpc_node_client;

pub use hlc::HlcClock;
pub use election::{ElectionManager, ElectionState, ElectionTimer};
pub use membership::{MembershipChange, MembershipChangeKind};
pub use replication::ReplicationCoordinator;
pub use state_machine::RaftStateMachine;
pub use transport::ReplicationTransport;
pub use types::{
    AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry, ReplicationConfig,
};
pub use wal_hook::{NoopReplicationHook, RaftReplicationHook, ReplicatedWal, WalReplicationHook};
pub use remote_backend::{InMemoryRpc, NodeRpcClient, PassthroughRpc, RemoteShardBackend};
pub use txn_id::TxnIdGenerator;

#[cfg(test)]
mod integration_tests;

#[cfg(test)]
pub(crate) use integration_tests::TestStorage;