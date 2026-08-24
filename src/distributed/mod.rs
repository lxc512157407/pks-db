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
/// 存算分离冷层 RPC 后端（plan34 #11 破环自 storage/tiered_store/backends 挪入：
/// 依赖 NodeRpcClient/NodeId 在本域，挪入后 storage→distributed 生产依赖归零；
/// storage 原位 re-export 保持 `backends::RemoteBlockPersistence` 路径零改动）
pub mod tiered_rpc;
pub mod transport;
pub mod txn_id;
pub mod types;
pub mod wal_hook;

pub mod background;
pub mod block_persistence;
pub mod cdc;
pub mod compute_cache;
pub mod cxl_memory;
pub mod leader_lease;
pub mod leader_redirect;
#[cfg(feature = "crypto-gm")]
pub mod node_auth;
pub mod raft_log;
pub mod runtime;
pub mod scaler;
pub mod shard_router;
pub mod shard_split;
pub mod shared_wal;
pub mod snapshot;
pub mod stateless_compute;
pub mod two_phase;

#[cfg(feature = "distributed")]
pub mod proto;

#[cfg(feature = "distributed")]
pub mod grpc_transport;

/// 消息级故障注入传输层（测试/混沌工程用）。
/// 包装任意 `ReplicationTransport`，按 seeded RNG 注入 drop/delay/duplicate。
pub mod faulty_transport;

#[cfg(feature = "distributed")]
pub mod grpc_node_client;

/// W3C Trace Context 传播（traceparent 解析/生成/线程局部上下文）。
///
/// P5：分布式追踪基础设施，不依赖完整 opentelemetry crate。
/// `distributed` feature 关闭时也不编译（追踪上下文仅服务于分布式链路）。
#[cfg(feature = "distributed")]
pub mod w3c_trace;

pub use block_persistence::SharedWalBlockPersistence;
pub use cdc::{
    CdcChangeSet, CdcEvent, CdcPosition, CdcProcessor, CdcStream, DistributedCdcManager,
    LocalCdcStream,
};
pub use compute_cache::ComputeNodeCache;
pub use cxl_memory::{CxlBlock, CxlMemoryPool, CxlPoolConfig, CxlRegionId, RemoteMemoryBackend};
pub use election::{ElectionManager, ElectionState, ElectionTimer};
pub use hlc::HlcClock;
pub use membership::{MembershipChange, MembershipChangeKind};
pub use remote_backend::{InMemoryRpc, NodeRpcClient, PassthroughRpc, RemoteShardBackend};
pub use replication::ReplicationCoordinator;
pub use scaler::{
    AutoScaleAction, ClusterScaler, ClusterSummary, ComputeNodeDesc, ComputeNodeState,
};
pub use shard_router::{
    AffinityGroup, ShardConfig, ShardId, ShardMap, ShardPlacement, ShardRouter, ShardStrategy,
    build_default_shard_map,
};
pub use shared_wal::{PalfLogEntry, PalfWal, SharedWal, local_shared_wal, single_node_shared_wal};
pub use state_machine::RaftStateMachine;
pub use stateless_compute::StatelessComputeNode;
pub use transport::ReplicationTransport;
pub use txn_id::TxnIdGenerator;
pub use types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry, ReplicationConfig};
pub use wal_hook::{NoopReplicationHook, RaftReplicationHook, ReplicatedWal, WalReplicationHook};

#[cfg(test)]
mod integration_tests;

#[cfg(test)]
pub(crate) use integration_tests::TestStorage;
