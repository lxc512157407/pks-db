//! RemoteShardBackend — 分布式透明化的 StorageBackend 实现
//!
//! 遵循 [plans/分布式.md §三-3.1](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 关键洞察
//!
//! `PksDb` 通过 `Arc<dyn StorageBackend>` 持有后端。`RemoteShardBackend` 实现同一 trait，
//! **上层 `DsqpExecutor`、`PksSqlRouter`、`PksTableProvider` 均无需修改**。
//!
//! ## 路由策略
//!
//! | 方法类别 | 路由策略 | 原因 |
//! |---------|---------|------|
//! | **DML** (`get`/`insert`/`scan`/`delete`/`update`) | 按 shard_key 路由到目标分片 | 数据只在一个分片上 |
//! | **DDL** (`create_table`/`drop_table`) | **走 Raft 日志** | DDL 是特殊 WalEntry，同一日志流复制 |
//! | **配置** (`set_region_size`/`set_gc_threshold`) | **走 Raft 日志** | 与 DDL 同理 |
//! | **注入** (`inject_entity_graph`) | 走 Raft 日志 | Schema 是全局元数据 |
//!
//! ## Phase 1 简化版
//!
//! 当前实现是 Phase 1 单分片路由——所有请求路由到 Leader 节点（不分片）。
//! Phase 2 将扩展为分片感知路由（按 shard_key 哈希分片）。

use std::sync::Arc;

use super::shard_router::ShardRouter;
use super::two_phase::TwoPhaseCoordinator;
use super::types::{ClusterConfig, NodeId};
use super::wal_hook::WalReplicationHook;
use crate::storage::pks_backend::StorageBackend;

pub use rpc::{InMemoryRpc, LocalBackendHandle, NodeRpcClient, PassthroughRpc};

mod routing;
mod rpc;
mod storage_impl;

#[cfg(test)]
mod tests;

/// RemoteShardBackend：分布式透明化的 StorageBackend 实现
///
/// - **DML 操作**：本地执行 + Raft 复制
/// - **DDL/配置/注入**：走 Raft 日志流复制到所有节点
/// - **单节点模式**：直接透传到本地 backend（passthrough，零开销）
/// - **Phase 2 分片模式**：通过 ShardRouter 按 table+key 路由到目标分片 Leader
pub struct RemoteShardBackend {
    /// 本节点存储后端
    local: Arc<dyn StorageBackend>,
    /// 集群配置
    config: ClusterConfig,
    /// Raft 复制 hook
    hook: Arc<dyn WalReplicationHook>,
    /// 节点 RPC 客户端（用于跨节点读写）
    rpc: Arc<dyn NodeRpcClient>,
    /// 已知 Leader ID（缓存）
    leader_id: parking_lot::RwLock<Option<NodeId>>,
    /// P2-1: 已知 Leader 的 term（配合 leader_id 防 stale leader 读）
    /// 收到更高 term 的 AppendEntries 时更新；is_local_leader 检查 term 是否过期
    known_leader_term: parking_lot::RwLock<u64>,
    /// Follower Lease 读决策器（None = 单节点/无 lease 检查）
    read_decider: Option<Arc<super::leader_lease::FollowerReadDecider>>,
    /// Phase 2 分片路由器（None = Phase 1 单分片模式）
    shard_router: Option<Arc<ShardRouter>>,
    /// Phase 2 跨分片 2PC 协调器（None = 未启用 2PC）
    two_phase: Option<Arc<TwoPhaseCoordinator>>,
    /// 统一钩子注册中心（PksHook）。
    ///
    /// `None` = 未启用（默认，leader_dml 跳过闸门，零开销）。
    /// 注入后 leader_dml 的③闸门(before_gate/after_gate)、单节点 after_wal、
    /// state_machine 的节点前/后(before_node/after_node)都经此 registry 触发。
    hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
    /// P2x：entity schema 图（inject_entity_graph 时留存副本）。
    ///
    /// update/update_atomic 把命名 map 展开为 schema 全宽位置序时取字段序用
    /// （apply 侧 compact_values_to_map 按 schema 位置对齐字段名）。本地是
    /// `Arc<dyn StorageBackend>` trait 对象，无法直接读 PaxBackend 的
    /// entity_graph——故注入时留存一份。None = 未注入（回退原行 field_names 序）。
    entity_graph: parking_lot::RwLock<
        Option<Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>>>,
    >,
    /// Phase 3 存算分离：计算节点无本地状态，所有读写必须经 shard_router 转发。
    ///
    /// `true` 时 `should_read_locally()` 强制返回 false，防止读操作落到 EmptyStorageBackend。
    stateless_mode: bool,
    /// Phase 1b: 计算节点热行缓存（仅 stateless_mode 下启用，减少热键 RPC 跳数）。
    compute_cache: Option<crate::distributed::compute_cache::ComputeNodeCache>,
    /// CR-2026-09-08-P3：per-shard Leader 认知表（shard → (leader, term)）。
    ///
    /// Multi-Raft 下每个 shard 组独立选举，Leader 可能各不相同；静态 ShardMap
    /// 的 leader 是初始分配，不随选举更新。此表由各 shard coordinator 的
    /// leader_change_hook 实时同步（engine builder 装配后注册），路由时优先
    /// 于静态 ShardMap（缺省回退静态——旧部署/未接线场景兼容）。
    /// None = per-shard 选举未启用（单 group 部署，走原 leader_id 路径）。
    /// CR-2026-09-08-P18：per-shard coordinator 引用（engine 装配注入）。
    /// 动态 Leader 认知冲突时的仲裁源：本机该 shard coordinator 实时 role
    /// 为 Leader → 目标就是本机（防止两节点动态表互指对方成转发环）。
    shard_coordinators: parking_lot::RwLock<
        std::collections::HashMap<
            crate::distributed::shard_router::ShardId,
            Arc<crate::distributed::replication::ReplicationCoordinator>,
        >,
    >,
    per_shard_leader_slot: parking_lot::RwLock<
        Option<
            parking_lot::RwLock<
                std::collections::HashMap<
                    crate::distributed::shard_router::ShardId,
                    (NodeId, u64),
                >,
            >,
        >,
    >,
}
