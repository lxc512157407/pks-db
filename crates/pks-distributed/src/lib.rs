//! pks-distributed — PKS-DB 分布式域（Plan34 S4-批B；root feature: `distributed`）
//!
//! 原 src/distributed 整域迁入（35 文件）。root 侧 src/distributed/mod.rs 薄转发
//! 保持全库 `crate::distributed::X` 引用零改动。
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

// ============================================================================
// Plan34 S4-批B 跨 crate 别名区（零改动迁移关键）
//
// 域内 35 文件的 `crate::storage::X` / `crate::error::X` / `crate::auth::X` 等
// 路径在本 crate 内原样解析——原 root 域模块在此以 pub mod re-export 呈现：
//   storage → pks_storage + pks_bitcask（root src/storage/mod.rs 同构压缩版）
//   error/entity/lock_util → pks_common
//   auth → pks_auth
//   protocol → pks_protocol
//   hooks → pks_hooks
//   crypto → pks_crypto（crypto-gm 面）
// 仅 crate::cache 例外（真身在 executor 域，不可反向依赖）——
// runtime 模块 3 处改经 CacheInvalidator trait 弱依赖注入（见该处批注）。
// ============================================================================

/// 存储域别名：pks-distributed 域内引用面的压缩映射（root src/storage/mod.rs 同构）。
pub mod storage {
    // —— pks_storage 直转 ——
    pub use pks_storage::observer;
    pub use pks_storage::pax_backend;
    pub use pks_storage::tiered_store;
    pub use pks_storage::wal;
    // pks_backend（StorageBackend trait/Row/CompactValue）真身 pks_common
    pub mod pks_backend {
        pub use pks_common::storage_backend::*;
        pub use pks_common::value::{CompactValue, Row, SmallStr};
        pub mod decimal {
            pub use pks_common::decimal::*;
        }
        // root src/storage/pks_backend/mod.rs 的 utils 转发（backend_utils::utils）
        pub mod utils {
            pub use pks_common::backend_utils::utils::*;
            pub use pks_common::backend_utils::utils::values_to_compact;
        }
        pub use pks_common::backend_utils::{serialize, timestamp};
        pub use pks_common::backend_utils::transaction;
        pub use pks_common::backend_utils::TimestampOracle;
        pub use pks_common::backend_utils::{IsolationLevel, Transaction, TransactionStatus};
    }
    // —— pks_common 转发（root storage 经 pks_backend/types 的等价路径）——
    pub use pks_common::binary_codec;
    pub use pks_common::io_util;
    // —— pks_bitcask 转发 ——
    pub use pks_bitcask::bitcask_backend;
}

/// 错误域别名（root crate::error → pks_common::error）。
pub mod error {
    pub use pks_common::error::*;
}

/// 实体域别名（root crate::entity → pks_common::entity）。
pub mod entity {
    pub use pks_common::entity::*;
}

/// 锁工具别名（root crate::lock_util → pks_common::lock_util）。
pub mod lock_util {
    pub use pks_common::lock_util::*;
}

/// 权限域别名（root crate::auth → pks_auth）。子模块路径（rbac/rls_mode/
/// principal_context/user_registry/sm9_node）与符号路径（current_principal/
/// stamp_insert_row/is_internal_table）均按 pks-auth lib.rs re-export 面呈现。
pub mod auth {
    // 常编面：owner_stamp/principal_context/rbac/user_registry 等归 root 常编链
    pub use pks_auth::*;
}

/// 协议域别名（root crate::protocol → pks_protocol；event/system_tables 子模块）。
pub mod protocol {
    pub use pks_protocol::*;
    pub use pks_common::change_event::{ChangeEvent, ChangeEventType};
    // event 真身 pks_common::change_event（root src/protocol/event.rs 同构转发）
    pub mod event {
        pub use pks_common::change_event::*;
    }
}

/// 钩子域别名（root crate::hooks → pks_hooks）。
pub mod hooks {
    pub use pks_hooks::*;
}

/// 加密域别名（root crate::crypto → pks_crypto；rng/sm9 子路径，crypto-gm 面）。
pub mod crypto {
    // rng 常编（pks-crypto 侧 rng 无门控）；sm9 子模块随 pks-crypto/crypto-gm
    // feature（本 crate crypto-gm 面）呈现
    pub use pks_crypto::crypto::*;
}

/// 自指别名：域内文件 `crate::distributed::types::X` 等“root 时代”自引用路径
/// 原样保留（lib.rs 根即是 distributed 域，重导出一次保路径成立）。
pub mod distributed {
    pub use crate::background;
    pub use crate::block_persistence;
    pub use crate::cdc;
    pub use crate::compute_cache;
    #[cfg(feature = "experimental-cxl")]
    pub use crate::cxl_memory;
    pub use crate::election;
    pub use crate::faulty_transport;
    #[cfg(feature = "distributed")]
    pub use crate::grpc_node_client;
    #[cfg(feature = "distributed")]
    pub use crate::grpc_transport;
    pub use crate::hlc;
    pub use crate::leader_lease;
    pub use crate::leader_redirect;
    pub use crate::membership;
    #[cfg(feature = "crypto-gm")]
    pub use crate::node_auth;
    #[cfg(feature = "distributed")]
    pub use crate::proto;
    pub use crate::raft_log;
    pub use crate::reconciliation;
    #[cfg(test)]
    pub(crate) use crate::integration_tests::TestStorage;
    pub use crate::remote_backend;
    pub use crate::replication;
    pub use crate::runtime;
    pub use crate::scaler;
    pub use crate::shard_router;
    pub use crate::shard_split;
    pub use crate::shared_wal;
    pub use crate::snapshot;
    pub use crate::state_machine;
    pub use crate::stateless_compute;
    pub use crate::tiered_rpc;
    pub use crate::transport;
    pub use crate::two_phase;
    pub use crate::txn_id;
    pub use crate::types;
    #[cfg(feature = "distributed")]
    pub use crate::w3c_trace;
    pub use crate::wal_hook;
}

pub mod election;
pub mod hlc;
pub mod membership;
/// 分布式对账（校验体系 ⑥）：Leader/Follower Raft 日志区间链式摘要比对，
/// `ReconciliationHook` 挂 ⑤ after_batch 周期探测（插件优先，不装零开销）。
/// 当前未接线：全仓无构造方，见模块头「当前状态」。
pub mod reconciliation;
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
#[cfg(feature = "experimental-cxl")]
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
#[cfg(feature = "experimental-cxl")]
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

/// 跨进程 failpoint 布防入口（plan41 §11.22）。
///
/// 进程启动时从 `FAILPOINTS` 环境变量静态布防（格式 `"pt1=return;pt2=off"`）——
/// raft-node 等多进程场景（WSL 集成测试）测试进程的 `fail::cfg` 够不到
/// 独立节点进程，环境变量是标准注入通道（TiKV fail-rs 同款）。单进程
/// 动态开关仍走 `fail::cfg`。failpoints 关闭时空实现零成本。
#[cfg(feature = "failpoints")]
pub fn setup_failpoints() {
    // 注：不用 FailList::setup()——其返回的守卫长期持有 SCENARIO 锁，
    // mem::forget 会死锁后续 fail::cfg；这里自解析同格式环境变量走
    // 进程级 cfg 注册表（与动态开关共存）。
    let Ok(spec) = std::env::var("FAILPOINTS") else { return };
    for cfg in spec.split(';') {
        let cfg = cfg.trim();
        if cfg.is_empty() {
            continue;
        }
        match cfg.split_once('=') {
            Some((name, action)) => {
                if let Err(e) = fail::cfg(name.trim(), action.trim()) {
                    eprintln!("[failpoints] cfg({name}, {action}) failed: {e}");
                } else {
                    eprintln!("[failpoints] armed: {name}={action}");
                }
            }
            None => eprintln!("[failpoints] ignored malformed entry: {cfg:?}"),
        }
    }
}
#[cfg(not(feature = "failpoints"))]
pub fn setup_failpoints() {}
pub use txn_id::TxnIdGenerator;
pub use types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry, ReplicationConfig};
pub use wal_hook::{NoopReplicationHook, RaftReplicationHook, ReplicatedWal, WalReplicationHook};

#[cfg(test)]
mod integration_tests;

#[cfg(test)]
pub(crate) use integration_tests::TestStorage;
#[cfg(test)]
mod tiered_rpc_tests;
