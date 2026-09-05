//! PKS-DB 分布式层（Plan34 S4-批B：已整体迁 crates/pks-distributed）
//!
//! 此处薄转发层保持全库 `crate::distributed::X` 引用零改动。
//! 域内 cfg 面与 root 对齐：crypto-gm（node_auth）、distributed（proto/
//! grpc_transport/grpc_node_client/w3c_trace）。

pub use pks_distributed::background;
pub use pks_distributed::block_persistence;
pub use pks_distributed::cdc;
pub use pks_distributed::compute_cache;
// CXL 内存池：pks-distributed 内 cfg(feature = "experimental-cxl") 门控，转发端同门对齐
#[cfg(feature = "experimental-cxl")]
pub use pks_distributed::cxl_memory;
pub use pks_distributed::election;
pub use pks_distributed::hlc;
pub use pks_distributed::leader_lease;
pub use pks_distributed::leader_redirect;
pub use pks_distributed::membership;
pub use pks_distributed::raft_log;
pub use pks_distributed::remote_backend;
pub use pks_distributed::replication;
pub use pks_distributed::runtime;
pub use pks_distributed::scaler;
pub use pks_distributed::shard_router;
pub use pks_distributed::shard_split;
pub use pks_distributed::shared_wal;
pub use pks_distributed::snapshot;
pub use pks_distributed::state_machine;
pub use pks_distributed::stateless_compute;
#[cfg(feature = "distributed")]
pub use pks_distributed::tiered_rpc;
pub use pks_distributed::transport;
pub use pks_distributed::two_phase;
pub use pks_distributed::txn_id;
pub use pks_distributed::types;
pub use pks_distributed::wal_hook;
#[cfg(feature = "crypto-gm")]
pub use pks_distributed::node_auth;
#[cfg(feature = "distributed")]
pub use pks_distributed::proto;
#[cfg(feature = "distributed")]
pub use pks_distributed::grpc_transport;
pub use pks_distributed::faulty_transport;
#[cfg(feature = "distributed")]
pub use pks_distributed::grpc_node_client;
#[cfg(feature = "distributed")]
pub use pks_distributed::w3c_trace;

// 顶层符号 re-export（原 mod.rs 尾部 pub use 面）
pub use pks_distributed::{
    AckLevel, AutoScaleAction, CdcChangeSet, CdcEvent, CdcPosition, CdcProcessor, CdcStream,
    ClusterConfig, ClusterScaler, ClusterSummary, ComputeNodeCache, ComputeNodeDesc,
    ComputeNodeState, DistributedCdcManager,
    ElectionManager, ElectionState, ElectionTimer, HlcClock, InMemoryRpc, LocalCdcStream,
    MembershipChange, MembershipChangeKind, NodeId, NodeRole, NodeRpcClient, NoopReplicationHook,
    PalfLogEntry, PalfWal, PassthroughRpc, RaftLogEntry, RaftReplicationHook, RaftStateMachine,
    RemoteShardBackend, ReplicatedWal, ReplicationConfig,
    ReplicationCoordinator, ReplicationTransport, ShardConfig, ShardId, ShardMap, ShardPlacement,
    ShardRouter, ShardStrategy, SharedWal, StatelessComputeNode, TxnIdGenerator, WalReplicationHook,
    AffinityGroup, build_default_shard_map, local_shared_wal, single_node_shared_wal,
};
// CXL 类型（CxlBlock 等）随 pks-distributed 的 experimental-cxl 门控走单独转发
#[cfg(feature = "experimental-cxl")]
pub use pks_distributed::{CxlBlock, CxlMemoryPool, CxlPoolConfig, CxlRegionId, RemoteMemoryBackend};

// 跨 crate 集成测试（原 #[cfg(test)] mod integration_tests 引 engine 装配面，
// 留 root 侧 tests/ 收编——S6 测试归位批次处理；此处不再挂载）。
