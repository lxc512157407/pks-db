//! 构造与 builder 面（自 routing.rs 1:1 下沉）：new / with_* / single_node。

use super::super::RemoteShardBackend;
use super::super::rpc::{NodeRpcClient, PassthroughRpc};
use crate::distributed::shard_router::ShardRouter;
use crate::distributed::two_phase::TwoPhaseCoordinator;
use crate::distributed::types::{ClusterConfig, NodeId};
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;
impl RemoteShardBackend {
    /// 创建 RemoteShardBackend
    pub fn new(
        local: Arc<dyn StorageBackend>,
        config: ClusterConfig,
        hook: Arc<dyn WalReplicationHook>,
        rpc: Arc<dyn NodeRpcClient>,
    ) -> Self {
        Self {
            local,
            config,
            hook,
            rpc,
            leader_id: parking_lot::RwLock::new(None),
            known_leader_term: parking_lot::RwLock::new(0),
            read_decider: None,
            shard_router: None,
            two_phase: None,
            hook_registry: None,
            entity_graph: parking_lot::RwLock::new(None),
            stateless_mode: false,
            compute_cache: None,
            per_shard_leader_slot: parking_lot::RwLock::new(None),
            shard_coordinators: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// CR-2026-09-08-P18：注入 per-shard coordinator（engine 装配）。
    pub fn set_shard_coordinators(
        &self,
        map: std::collections::HashMap<
            crate::distributed::shard_router::ShardId,
            Arc<crate::distributed::replication::ReplicationCoordinator>,
        >,
    ) {
        *self.shard_coordinators.write() = map;
    }

    /// CR-2026-09-08-P3：启用 per-shard Leader 认知表（Multi-Raft 部署）。
    ///
    /// 启用后路由优先查动态表（`update_shard_leader` 同步），miss 回退静态
    /// ShardMap。由 engine builder 在注册 shard 级 leader_change_hook 前调用。
    pub fn enable_per_shard_leader_tracking(&self) {
        let mut w = self.per_shard_leader_slot.write();
        if w.is_none() {
            *w = Some(parking_lot::RwLock::new(HashMap::new()));
        }
    }

    /// CR-2026-09-08-P3：更新某 shard 的 Leader 认知（leader_change_hook 驱动）。
    ///
    /// `(Some(leader), term)` = 该 shard 确认 Leader；`(None, term)` = 该 shard
    /// step down（移除条目，路由回退静态 ShardMap，等待新选举）。
    /// 同 shard 只接受 ≥ 已知 term 的更新（防旧消息回写）。
    pub fn update_shard_leader(
        &self,
        shard: crate::distributed::shard_router::ShardId,
        leader: Option<NodeId>,
        term: u64,
    ) {
        let slot = self.per_shard_leader_slot.read();
        if let Some(ref table) = *slot {
            let mut w = table.write();
            match leader {
                Some(id) => {
                    let accept = w
                        .get(&shard)
                        .map(|(_, known_term)| term >= *known_term)
                        .unwrap_or(true);
                    if accept {
                        w.insert(shard, (id, term));
                    }
                }
                None => {
                    w.remove(&shard);
                }
            }
        }
    }

    /// CR-2026-09-08-P3：查询某 shard 的动态 Leader 认知（未启用/未知 → None）。
    pub fn shard_leader_of(
        &self,
        shard: crate::distributed::shard_router::ShardId,
    ) -> Option<NodeId> {
        let slot = self.per_shard_leader_slot.read();
        slot.as_ref()?
            .read()
            .get(&shard)
            .map(|(id, _)| *id)
    }

    /// Phase 2：注入分片路由器
    pub fn with_shard_router(mut self, router: Arc<ShardRouter>) -> Self {
        self.shard_router = Some(router);
        self
    }

    /// Phase 2：注入 2PC 协调器
    pub fn with_two_phase(mut self, coord: Arc<TwoPhaseCoordinator>) -> Self {
        self.two_phase = Some(coord);
        self
    }

    /// 统一钩子体系：注入 `HookRegistry`（PksHook）。
    ///
    /// 不设置则 hook_registry = None，leader_dml 跳过③闸门/单节点 after_wal——
    /// 即权限/新鲜度/归属/审计钩子全部失效（非"零开销"的良性跳过，是安全能力缺失）。
    /// 生产构建路径（PksDbBuilder.build → build_remote_backend）恒注入；
    /// None 仅出现在直接构造 RemoteShardBackend 的测试。
    /// 注入后 leader_dml 的③闸门、单节点 after_wal、节点前/后经此 registry 触发。
    pub fn with_hook_registry(mut self, registry: Arc<crate::hooks::HookRegistry>) -> Self {
        self.hook_registry = Some(registry);
        self
    }

    /// 注入 Lease 读决策器（由 DistributedRuntime 在构造时调用）
    pub fn with_read_decider(
        mut self,
        decider: Arc<crate::distributed::leader_lease::FollowerReadDecider>,
    ) -> Self {
        self.read_decider = Some(decider);
        self
    }

    /// Phase 3：标记为存算分离模式（计算节点无本地状态）。
    ///
    /// 设置后 `should_read_locally()` 强制返回 false，所有读操作经 shard_router 转发到存储节点，
    /// 避免落到 EmptyStorageBackend 返回空结果。
    pub fn with_stateless_mode(mut self, stateless: bool) -> Self {
        self.stateless_mode = stateless;
        self
    }

    /// Phase 1b: 注入计算节点热行缓存（仅 stateless_mode 下生效）。
    pub fn with_compute_cache(
        mut self,
        cache: crate::distributed::compute_cache::ComputeNodeCache,
    ) -> Self {
        self.compute_cache = Some(cache);
        self
    }

    /// 若 cache 存在则注入，否则返回 self（供 StatelessComputeNode::storage_backend 链式调用）。
    pub fn with_compute_cache_if_any(
        mut self,
        cache: Option<crate::distributed::compute_cache::ComputeNodeCache>,
    ) -> Self {
        if cache.is_some() {
            self.compute_cache = cache;
        }
        self
    }

    /// 单节点模式（passthrough 透传到本地 backend，零开销）
    pub fn single_node(local: Arc<dyn StorageBackend>) -> Self {
        Self {
            local,
            config: ClusterConfig::single_node(),
            hook: Arc::new(crate::distributed::wal_hook::NoopReplicationHook),
            rpc: Arc::new(PassthroughRpc),
            leader_id: parking_lot::RwLock::new(Some(NodeId::new(1))),
            known_leader_term: parking_lot::RwLock::new(1), // 单节点 term 1
            read_decider: None,
            shard_router: None,
            two_phase: None,
            hook_registry: None,
            entity_graph: parking_lot::RwLock::new(None),
            stateless_mode: false,
            compute_cache: None,
            per_shard_leader_slot: parking_lot::RwLock::new(None),
            shard_coordinators: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }
}
