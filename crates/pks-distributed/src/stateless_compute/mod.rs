//! 无状态计算节点（Stateless Compute Node）
//!
//! 遵循 [plans/分布式.md Phase 3](file:///f:/datachain/pks-db/plans/分布式.md) 存算分离设计。
//!
//! ## 设计动机
//!
//! Phase 1/2 中，每个节点同时承担计算和存储：
//! ```text
//!   Node = 计算（DsqpExecutor）+ 存储（PaxBackend）+ WAL（GroupCommitWal）+ Raft
//! ```
//!
//! 节点宕机后，本地 WAL 和存储都需要恢复，RTO 受限于日志重放速度。
//!
//! Phase 3 将计算与存储解耦：
//! ```text
//!   Compute Node（无状态）         Storage Node（有状态）
//!   ┌─────────────────┐          ┌─────────────────┐
//!   │ DsqpExecutor    │          │ PaxBackend      │
//!   │ PksSqlRouter    │          │ GroupCommitWal  │
//!   │ SharedWal (read)│ ←─────→ │ SharedWal (write)│
//!   │ 无本地 WAL      │          │ PAX + Bitcask   │
//!   │ 无本地存储      │          │ Raft 共识       │
//!   └─────────────────┘          └─────────────────┘
//! ```
//!
//! ## 无状态保证
//!
//! 计算节点不持有任何需要恢复的本地状态：
//! - **无本地 WAL**：所有写入通过 `SharedWal::append()` 发给共享日志服务
//! - **无本地存储**：所有读取通过 `Arc<dyn StorageBackend>` 转发到存储节点
//! - **可丢弃**：计算节点宕机后直接丢弃，新节点从 `SharedWal::read_from(last_lsn)` 恢复
//! - **秒级扩缩容**：新节点启动 → 连接 SharedWal → 重放增量日志 → 加入服务
//!
//! ## 与 Phase 1/2 的关系
//!
//! Phase 1/2 的 `PksDb` 直接持有 `GroupCommitWal` + `PaxBackend`。
//! Phase 3 的 `StatelessComputeNode` 持有 `SharedWal`（只读） + `RemoteShardBackend`（转发）。
//!
//! Phase 1/2 代码路径完全不变。Phase 3 是可选的新部署模式。

use std::sync::Arc;

use super::scaler::ClusterScaler;
use super::shared_wal::SharedWal;
use super::types::{ClusterConfig, NodeId, ReplicationConfig};
use crate::distributed::remote_backend::{NodeRpcClient, RemoteShardBackend};
use crate::distributed::shard_router::ShardRouter;
use crate::error::PksResult;
use crate::storage::pks_backend::StorageBackend;

// ────────────────────────────────────────────────────────────────────────────────
// EmptyStorageBackend — 空存储后端（计算节点无缓存时占位）
// ────────────────────────────────────────────────────────────────────────────────

/// 无状态计算节点
///
/// Phase 3 部署模式：计算节点不持有本地 WAL 和存储，
/// 所有写入通过 SharedWal 发给存储节点，所有读取通过 RemoteShardBackend 转发。
///
/// ## 生命周期
///
/// ```text
///   1. 创建节点（指定 node_id + shared_wal + rpc）
///   2. 连接 SharedWal，获取 last_lsn
///   3. 重放增量日志（可选，用于缓存预热）
///   4. 加入集群，开始服务
///   5. 正常退出 → 通知集群
///   6. 异常退出 → 直接丢弃（无状态，无恢复 needed）
/// ```
pub struct StatelessComputeNode {
    /// 节点 ID
    node_id: NodeId,
    /// 共享 WAL（只读，用于恢复 + 时间戳对齐）
    shared_wal: Arc<dyn SharedWal>,
    /// 存储后端 RPC（转发 DML 到存储节点）
    rpc: Arc<dyn NodeRpcClient>,
    /// 分片路由器（决定数据路由到哪个存储节点）
    shard_router: Arc<ShardRouter>,
    /// 本地存储后端（用于本地缓存 / 临时状态，非持久化）
    local_cache: Option<Arc<dyn StorageBackend>>,
    /// Phase 1b: 热行缓存（stateless_mode 下减少热键 RPC 跳数）
    compute_cache: Option<crate::distributed::compute_cache::ComputeNodeCache>,
    /// 集群扩缩容管理器（可选，用于自动注册 + 心跳 + 服务发现）
    cluster_scaler: Option<Arc<ClusterScaler>>,
    /// 对外服务地址；未配置时不向 ClusterScaler 注册伪造地址。
    rpc_addr: Option<std::net::SocketAddr>,
    /// 最后应用的 LSN（用于崩溃恢复时的增量重放）
    last_applied_lsn: std::sync::atomic::AtomicU64,
    /// 是否正在运行
    running: Arc<std::sync::atomic::AtomicBool>,
}

mod empty_backend;
pub use empty_backend::EmptyStorageBackend;
mod node_impl;

#[cfg(test)]
mod tests {
    use super::super::shared_wal::PalfWal;
    use super::*;
    use crate::distributed::shard_router::{ShardConfig, ShardRouter};
    use crate::distributed::types::{AckLevel, NodeAddr, NodeId};
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    fn make_shard_router() -> Arc<ShardRouter> {
        let config = Arc::new(ShardConfig::default());
        let nodes = vec![NodeAddr {
            id: NodeId::new(1),
            rpc_addr: "127.0.0.1:8001".parse().unwrap(),
            internal_addr: None,
            rack_id: None,
        }];
        let shard_map = crate::distributed::shard_router::build_default_shard_map(4, &nodes, 3);
        Arc::new(ShardRouter::new(config, shard_map, Vec::new()))
    }

    #[test]
    fn stateless_node_creation() {
        let wal = Arc::new(PalfWal::new(1, true));
        let router = make_shard_router();
        let node = StatelessComputeNode::new(
            NodeId::new(1),
            wal,
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            router,
        );

        assert_eq!(node.node_id(), NodeId::new(1));
        assert!(!node.is_running());
    }

    #[test]
    fn stateless_node_start_stop() {
        let wal = Arc::new(PalfWal::new(1, true));
        let router = make_shard_router();
        let node = StatelessComputeNode::new(
            NodeId::new(1),
            wal,
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            router,
        );

        node.start().unwrap();
        assert!(node.is_running());

        node.stop();
        assert!(!node.is_running());
    }

    #[test]
    fn stateless_node_double_start_fails() {
        let wal = Arc::new(PalfWal::new(1, true));
        let router = make_shard_router();
        let node = StatelessComputeNode::new(
            NodeId::new(1),
            wal,
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            router,
        );

        node.start().unwrap();
        assert!(node.start().is_err());
    }

    #[test]
    fn stateless_node_last_lsn_tracking() {
        let wal = Arc::new(PalfWal::new(1, true));
        let router = make_shard_router();
        let node = StatelessComputeNode::new(
            NodeId::new(1),
            wal.clone(),
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            router,
        );

        // 写入一些日志
        let e1 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![1],
        );
        let e2 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            2,
            vec![2],
        );
        wal.append(&[e1, e2], AckLevel::LeaderOnly).unwrap();

        node.start().unwrap();
        // last_applied_lsn 初始为 0，start 后应仍为 0（骨架未实际重放）
        assert_eq!(node.last_applied_lsn(), 0);
    }

    #[test]
    fn palf_wal_is_leader_reflects_set_leader() {
        let wal = Arc::new(PalfWal::new(1, false));
        let router = make_shard_router();
        let node = StatelessComputeNode::new(
            NodeId::new(1),
            wal.clone(),
            Arc::new(crate::distributed::remote_backend::PassthroughRpc),
            router,
        );

        assert!(!node.is_log_leader());

        wal.set_leader(true);
        assert!(node.is_log_leader());
    }
}
