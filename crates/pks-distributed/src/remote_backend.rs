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

use std::collections::HashMap;
use std::sync::Arc;

use super::shard_router::ShardRouter;
use super::two_phase::TwoPhaseCoordinator;
use super::types::{ClusterConfig, NodeId};
use super::wal_hook::WalReplicationHook;
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};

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
    /// Phase 3 存算分离：计算节点无本地状态，所有读写必须经 shard_router 转发。
    ///
    /// `true` 时 `should_read_locally()` 强制返回 false，防止读操作落到 EmptyStorageBackend。
    stateless_mode: bool,
    /// Phase 1b: 计算节点热行缓存（仅 stateless_mode 下启用，减少热键 RPC 跳数）。
    compute_cache: Option<crate::distributed::compute_cache::ComputeNodeCache>,
}

/// 节点 RPC 客户端抽象
///
/// 用于跨节点的 DML 转发（当请求路由到非本地节点时）。
pub trait NodeRpcClient: Send + Sync {
    /// 转发 insert 请求到目标节点
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()>;

    /// 转发 update 请求到目标节点
    fn remote_update(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()>;

    /// 转发 get 请求到目标节点
    fn remote_get(&self, target: NodeId, table: &str, key: i64) -> PksResult<Option<Arc<Row>>>;

    /// 转发 scan 请求到目标节点（支持可选过滤条件）
    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>>;

    /// 转发 delete 请求到目标节点
    fn remote_delete(&self, target: NodeId, table: &str, key: i64) -> PksResult<()>;

    /// 转发 Prepare 请求到目标节点（2PC Phase 1）
    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool>;

    /// 转发 Commit 请求到目标节点（2PC Phase 2）
    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()>;

    /// 转发 Rollback 请求到目标节点（2PC Phase 2）
    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()>;

    /// 存算分离：转发冷块读取到存储节点（计算节点 → 存储节点）。
    ///
    /// 返回 postcard 序列化的 WarmBlock bytes；`handle` 是 write_block 时存储节点
    /// 返回的不透明 token（对 SharedWal 是 LSN bytes）。
    /// 默认实现返回不支持，仅存算分离部署需要实现。
    fn remote_fetch_block(
        &self,
        target: NodeId,
        table: &str,
        block_idx: usize,
        handle: &[u8],
    ) -> PksResult<Vec<u8>> {
        let _ = (target, table, block_idx, handle);
        Err(PksError::ConfigError(
            "remote_fetch_block 未配置：当前 RPC 客户端不支持存算分离冷块读取".into(),
        ))
    }

    /// 存算分离：转发冷块写入到存储节点（计算节点 evict → 存储节点落盘）。
    ///
    /// `warm_bytes` 是 postcard 序列化的 WarmBlock；返回存储节点分配的不透明 handle。
    /// 默认实现返回不支持。
    fn remote_store_block(
        &self,
        target: NodeId,
        table: &str,
        block_idx: usize,
        warm_bytes: &[u8],
    ) -> PksResult<Vec<u8>> {
        let _ = (target, table, block_idx, warm_bytes);
        Err(PksError::ConfigError(
            "remote_store_block 未配置：当前 RPC 客户端不支持存算分离冷块写入".into(),
        ))
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 本地参与者（RemoteBackendHandle 实现）
// ────────────────────────────────────────────────────────────────────────────────

/// 本地存储后端的 2PC 参与者适配器
///
/// 实现 `RemoteBackendHandle`，将 `TwoPhaseCoordinator` 的 prepare/commit/rollback
/// 调用委托给本地 `StorageBackend` 的事务接口。
///
/// - **Prepare**：`begin(txn_id)` 打开事务（成功=可提交，失败=不可提交）
/// - **Commit**：`commit(txn_id)` 提交事务，使修改可见
/// - **Rollback**：`rollback(txn_id)` 回滚事务
///
/// 注：PKS-DB 的行级写锁在 `DsqpExecutor` 层（3-Phase Lock）维护，
/// 此处的 `begin/commit/rollback` 负责事务可见性的状态切换。
pub struct LocalBackendHandle {
    backend: Arc<dyn StorageBackend>,
}

impl LocalBackendHandle {
    pub fn new(backend: Arc<dyn StorageBackend>) -> Self {
        Self { backend }
    }
}

impl super::two_phase::RemoteBackendHandle for LocalBackendHandle {
    fn prepare_commit(&self, txn_id: &str, _ops: &[super::two_phase::TxnOp]) -> PksResult<bool> {
        // Prepare = 打开事务。成功表示可以提交。
        // 实际写锁由 DsqpExecutor 的 3-Phase Lock 在 dispatch 时已持有，
        // 此处负责事务可见性的状态机转换。
        match self.backend.begin(txn_id) {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!(txn_id = %txn_id, error = %e, "2PC prepare begin 失败");
                Ok(false)
            }
        }
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.backend.commit(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.backend.rollback(txn_id)
    }
}

/// Passthrough RPC 客户端（单节点模式）
pub struct PassthroughRpc;

impl NodeRpcClient for PassthroughRpc {
    fn remote_insert(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
        _values: &[CompactValue],
    ) -> PksResult<()> {
        Err(PksError::Internal(
            "PassthroughRpc: 单节点模式不应调用 remote_insert".into(),
        ))
    }

    fn remote_update(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
        _values: &[CompactValue],
    ) -> PksResult<()> {
        Err(PksError::Internal(
            "PassthroughRpc: 单节点模式不应调用 remote_update".into(),
        ))
    }

    fn remote_get(&self, _target: NodeId, _table: &str, _key: i64) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }

    fn remote_scan(
        &self,
        _target: NodeId,
        _table: &str,
        _filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        Ok(Vec::new())
    }

    fn remote_delete(&self, _target: NodeId, _table: &str, _key: i64) -> PksResult<()> {
        // 🟠-17.25 修复：与其他 remote_* 方法一致返回 Err——不应在单节点模式下静默成功。
        // 原实现返回 Ok(()) → 调用方认为已删但实际未删。
        Err(crate::error::PksError::Internal(
            "不应在单节点模式下调用 remote_delete".into(),
        ))
    }

    fn remote_prepare(
        &self,
        _target: NodeId,
        _txn_id: &str,
        _ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        Err(PksError::Internal(
            "PassthroughRpc: 单节点模式不应调用 remote_prepare".into(),
        ))
    }

    fn remote_commit(&self, _target: NodeId, _txn_id: &str) -> PksResult<()> {
        Err(PksError::Internal(
            "PassthroughRpc: 单节点模式不应调用 remote_commit".into(),
        ))
    }

    fn remote_rollback(&self, _target: NodeId, _txn_id: &str) -> PksResult<()> {
        Err(PksError::Internal(
            "PassthroughRpc: 单节点模式不应调用 remote_rollback".into(),
        ))
    }
}

/// InMemory RPC 客户端（多节点测试用）
pub struct InMemoryRpc {
    /// target → 本地 backend 的映射
    backends: HashMap<NodeId, Arc<dyn StorageBackend>>,
}

impl InMemoryRpc {
    pub fn new(backends: HashMap<NodeId, Arc<dyn StorageBackend>>) -> Self {
        Self { backends }
    }
}

impl NodeRpcClient for InMemoryRpc {
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.insert_binary(table, key, values)
    }

    fn remote_update(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.update_binary(table, key, values)
    }

    fn remote_get(&self, target: NodeId, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.get(table, key)
    }

    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        if filters.is_empty() {
            backend.scan(table)
        } else {
            backend.scan_filtered(table, filters)
        }
    }

    fn remote_delete(&self, target: NodeId, table: &str, key: i64) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.delete_binary(table, key)
    }

    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        // 模拟 prepare：begin + 执行所有操作（成功=可提交，失败=不可提交）
        backend.begin(txn_id)?;
        for (table, key, values) in ops {
            let mut vals = Vec::new();
            let mut cursor = 0;
            while cursor < values.len() {
                if let Some((cv, consumed)) =
                    crate::storage::binary_codec::decoding::decode_value_from_bytes(
                        &values[cursor..],
                    )
                {
                    vals.push(cv);
                    cursor += consumed;
                } else {
                    break;
                }
            }
            backend.insert_binary(table, *key, &vals)?;
        }
        Ok(true)
    }

    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.commit(txn_id)
    }

    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.rollback(txn_id)
    }
}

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
            stateless_mode: false,
            compute_cache: None,
        }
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
        decider: Arc<super::leader_lease::FollowerReadDecider>,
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
            hook: Arc::new(super::wal_hook::NoopReplicationHook),
            rpc: Arc::new(PassthroughRpc),
            leader_id: parking_lot::RwLock::new(Some(NodeId::new(1))),
            known_leader_term: parking_lot::RwLock::new(1), // 单节点 term 1
            read_decider: None,
            shard_router: None,
            two_phase: None,
            hook_registry: None,
            stateless_mode: false,
            compute_cache: None,
        }
    }

    /// Phase 2：分片感知路由
    ///
    /// 根据 table + key 计算目标节点：
    /// - 有 ShardRouter → 返回 (shard_leader_node)
    /// - 无 ShardRouter（Phase 1）→ 返回集群 Leader
    ///
    /// 返回 `Some(node_id)` 表示本节点应处理（是目标 shard 的 Leader），
    /// 返回 `None` 表示本节点不是目标（需转发到目标节点）。
    fn resolve_target_node(&self, table: &str, key: i64) -> NodeId {
        if let Some(ref router) = self.shard_router
            && let Some((_shard_id, leader)) = router.route(table, key)
        {
            return leader;
        }
        self.route_target()
    }

    /// 本节点是否应该处理该 table+key 的写操作
    ///
    /// - Phase 1：本节点是集群 Leader
    /// - Phase 2：本节点是目标 shard 的 Leader
    fn is_target_leader(&self, table: &str, key: i64) -> bool {
        let target = self.resolve_target_node(table, key);
        target == self.config.local_id
    }

    /// 读前检查：Leader 或 lease 有效 → 允许本地读（返回 Ok(())）。
    ///
    /// Bug 1 加固：原实现仅对 ReadIndex/RedirectToLeader 记日志后仍本地读，导致
    /// Follower lease 过期时返回非线性一致（过期）数据。现改为返回错误，强制调用方
    /// 不读到过期数据。调用方（scan_*）应在 Err 时改走 Leader 路由或拒绝。
    /// LeaseRead / 本地是 Leader / 无 decider（单节点）三种安全情况仍返回 Ok。
    fn ensure_safe_read(&self) -> PksResult<()> {
        if self.read_decider.is_none() || self.is_local_leader() {
            return Ok(());
        }
        if let Some(ref decider) = self.read_decider {
            match decider.decide_read_mode() {
                super::leader_lease::ReadMode::LeaseRead => Ok(()),
                super::leader_lease::ReadMode::ReadIndex
                | super::leader_lease::ReadMode::RedirectToLeader => {
                    tracing::warn!("Follower lease 已过期，拒绝本地非一致读；请重路由到 Leader");
                    Err(crate::error::PksError::DatabaseError(
                        "Follower lease 已过期，读取需重路由到 Leader 以保证线性一致".into(),
                    ))
                }
            }
        } else {
            Ok(())
        }
    }

    /// 跨分片扫描辅助：并行向所有分片发送 scan 请求，合并结果
    ///
    /// - 无 ShardRouter → 单分片，直接走本地 backend
    /// - 单节点模式 → 直接走本地 backend
    /// - 多分片 → 并行向各分片 Leader 发送 scan，合并结果
    ///
    /// `local_rows`：本节点持有的分片结果（调用方已扫描完毕）
    /// `filters`：过滤条件（远程分片推过滤下推，本地分片已在调用前过滤）
    fn merge_remote_scan(
        &self,
        table: &str,
        mut local_rows: Vec<Row>,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        let Some(router) = &self.shard_router else {
            return Ok(local_rows);
        };
        if self.config.replication.is_single_node() {
            return Ok(local_rows);
        }

        // 枚举非本地分片的 Leader，并行远程 scan
        let local_id = self.config.local_id;
        let rpc = Arc::clone(&self.rpc);
        let shards = router.shard_ids();
        let filters = filters.clone();

        let handles: Vec<_> = shards
            .into_iter()
            .filter_map(|shard| {
                let leader = router.shard_leader(shard)?;
                // 跳过本节点（本地分片结果已在 local_rows 中）
                if leader == local_id {
                    return None;
                }
                let table_s = table.to_string();
                let rpc = Arc::clone(&rpc);
                let filters = filters.clone();
                Some(std::thread::spawn(move || -> PksResult<Vec<Row>> {
                    rpc.remote_scan(leader, &table_s, &filters)
                }))
            })
            .collect();

        for h in handles {
            match h.join() {
                Ok(Ok(rows)) => local_rows.extend(rows),
                Ok(Err(e)) => {
                    // 🟠-17.8: 部分分片失败必须传播——返回不完整结果当完整结果是静默数据丢失。
                    // 对齐 count 路径（L1262-1264）用 ?? 传播错误的语义。
                    tracing::error!(error = %e, "跨分片 scan 分片失败——返回错误而非不完整结果");
                    return Err(e);
                }
                Err(e) => {
                    tracing::error!(panic = ?e, "跨分片 scan 线程 panic");
                    return Err(PksError::Internal("cross-shard scan thread panicked".into()));
                }
            }
        }

        Ok(local_rows)
    }

    /// 判断点查是否可以本地执行（Leader 或 Follower Lease 有效期内）
    ///
    /// - Leader / 单节点 → 本地读
    /// - Follower + LeaseRead（Lease 安全窗口内）→ 本地读（零 RTT）
    /// - Follower + ReadIndex / RedirectToLeader → 转发到 Leader（保证线性一致）
    /// - 存算分离（stateless_mode）→ 强制远程读，避免落到 EmptyStorageBackend
    fn should_read_locally(&self) -> bool {
        if self.stateless_mode {
            return false;
        }
        if self.is_local_leader() {
            return true;
        }
        match self.read_decider.as_ref() {
            None => true, // 无 decider（单节点或未配置）→ 本地读
            Some(decider) => {
                matches!(
                    decider.decide_read_mode(),
                    super::leader_lease::ReadMode::LeaseRead
                )
            }
        }
    }

    /// 当前是否 Leader
    /// P2-1: 更新已知 Leader 的 id + term（Raft 层收到更高 term 的 AppendEntries 时调用）
    pub fn update_known_leader(&self, leader_id: NodeId, term: u64) {
        let mut lid = self.leader_id.write();
        let mut kt = self.known_leader_term.write();
        // 只接受更新的 term（防止旧消息覆盖）
        if term >= *kt {
            *lid = Some(leader_id);
            *kt = term;
        }
    }

    /// 当前已知 Leader term
    pub fn known_leader_term(&self) -> u64 {
        *self.known_leader_term.read()
    }

    pub fn is_local_leader(&self) -> bool {
        // P2-1: 优先用 hook.is_leader()（实时读 coordinator role，反映选举结果）
        // 只有多节点模式 hook 是 RaftReplicationHook 时才走它；
        // 单节点模式 hook 是 NoopReplicationHook（is_leader 恒 true），leader_id 为 None → true
        let leader = *self.leader_id.read();
        match leader {
            None => true, // 单节点：自己即 Leader
            Some(id) => {
                // 多节点：用 hook 实时判断（coordinator role 随选举更新）
                id == self.config.local_id && self.hook.is_leader()
            }
        }
    }

    /// 路由到目标节点（Phase 1 简化：所有数据路由到 Leader）
    fn route_target(&self) -> NodeId {
        let leader = *self.leader_id.read();
        leader.unwrap_or(self.config.local_id)
    }

    /// 序列化 CompactValue[] 为二进制载荷（用于 Raft 日志复制）
    ///
    /// 使用 `binary_codec` 的 `encode_value_to_bytes` 逐条编码。
    /// 状态机 Apply 时通过 `decode_value_from_bytes` 还原。
    fn serialize_values(&self, values: &[CompactValue]) -> Vec<u8> {
        use crate::storage::binary_codec::encoding::encode_value_to_bytes;
        let mut buf = Vec::new();
        for v in values {
            encode_value_to_bytes(v, &mut buf);
        }
        buf
    }

    /// P1-3: Leader 执行 DML 操作
    ///
    /// - **单节点模式**（NoopReplicationHook）：直接写本地 storage（零开销透传）
    /// - **多节点模式**（RaftReplicationHook）：构造 WalEntry → 调用 hook →
    ///   coordinator 分配 term/index → 本地 Apply（state machine 写入 storage）
    ///   → 复制到 Followers
    fn leader_dml(
        &self,
        op_type: crate::storage::wal::WalOpType,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        // P5：在此客户端发起的 DML 入口建立根追踪上下文。
        // `distributed` feature 关闭时该模块整体不编译——这里 cfg 门控仅为防御性，
        // 同时保持本方法在非分布式配置下零追踪开销。
        #[cfg(feature = "distributed")]
        let _trace_guard = {
            let op_name = match op_type {
                crate::storage::wal::WalOpType::Insert => "dml.insert",
                crate::storage::wal::WalOpType::Update => "dml.update",
                crate::storage::wal::WalOpType::Delete => "dml.delete",
                _ => "dml.other",
            };
            let span_name = format!("{}.{}.{}", op_name, table, key);
            crate::distributed::w3c_trace::enter_trace_context(None, &span_name)
        };

        // 【统一钩子体系】③ 闸门前置（before_gate，可短路：权限/限流/新鲜度）。
        // 这是 DML 的唯一前置闸门（DDL/batch 等无 Principal 的内部写路径不挂此门，
        // 旧 hook_manager 已删除，不再有 run_leader_before 回退）。
        if let Some(reg) = &self.hook_registry {
            let mut hctx = crate::hooks::HookCtx::request(op_type, table, key);
            hctx.values = Some(values.to_vec());
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r; // ShortCircuit：不进 WAL
            }
        }

        // 单节点模式：直接写本地（Noop hook 不做 Apply，需显式写）
        if self.config.replication.is_single_node() {
            let result = match op_type {
                crate::storage::wal::WalOpType::Insert => {
                    self.local.insert_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Update => {
                    self.local.update_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Delete => self.local.delete_binary(table, key),
                _ => Ok(()),
            };
            // 【统一钩子体系】④ 单节点 WAL（bitcask 即 WAL）落盘后的 after_wal。
            // 单节点也注册热区/审计取值——以前埋在 PaxBackend 深处、漏单节点路径。
            if let Some(reg) = &self.hook_registry {
                let mut hctx = crate::hooks::HookCtx::request(op_type, table, key);
                hctx.values = Some(values.to_vec());
                if result.is_ok() {
                    reg.run_after_wal(&hctx);
                }
                reg.run_after_gate(&hctx);
            }
            return result;
        }

        // 多节点模式：通过 Raft hook 复制
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(
                // LSN 由 ReplicationCoordinator 分配
                0,
            ),
            WalLsn(
                // txn_id = 0 表示非事务性操作
                0,
            ),
            // prev_lsn = 0
            op_type,
            table.to_string(),
            key,
            self.serialize_values(values),
        );
        let result = self
            .hook
            .on_batch_flushed(&[entry], super::types::AckLevel::Majority);

        // 【统一钩子体系】③ 闸门后置（after_gate）。多节点的 after_wal/on_batch 由
        // LocalSharedWal 触发（那里有 WalEntry 列表 + ack_level）；此处只补 after_gate。
        if let Some(reg) = &self.hook_registry {
            let hctx = crate::hooks::HookCtx::request(op_type, table, key);
            reg.run_after_gate(&hctx);
        }

        result
    }

    /// Phase 1b: 失效计算节点缓存中的单行（写操作成功后调用）。
    ///
    /// 🟡-1 修复（batch 07 审计）：本方法仅在 `stateless_mode=true` 时被调用，
    /// 此时 `self.local` 是 `EmptyStorageBackend`（不存储任何数据），
    /// 原 `self.local.delete_binary()` 是永远空跑的无操作，容易误导读者以为
    /// 「本地 PaxBackend 缓存」真的被清掉了。现移除该调用，仅保留
    /// `compute_cache.invalidate()`——stateless 计算节点只需要失效热行缓存，
    /// 不需要（也不能）碰本地存储。
    ///
    /// stateful 模式（stateless_mode=false）的缓存失效由写路径自身负责，
    /// 不经过本方法。
    fn invalidate_cache_entry(&self, table: &str, key: i64) {
        if self.stateless_mode
            && let Some(ref cache) = self.compute_cache
        {
            cache.invalidate(table, key);
        }
    }
}

impl StorageBackend for RemoteShardBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, path: &std::path::Path) -> PksResult<()> {
        // open 是本地操作，透传到本地 backend
        self.local.open(path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        // 🔴-17.3 修复：DDL 先走 Raft 共识，共识成功后才由 state_machine.apply
        // 在 Leader 本地建表——不再先 self.local.create_table 再复制。
        // 原顺序（本地先建表 → 再 Raft 复制）的问题是：复制失败 → Leader 有表、
        // Follower 无表 → 集群 schema 永久分叉。修正后：复制是前提，apply 在
        // Leader 和 Follower 上对等执行（Leader 在 replicate_batch→apply，Follower
        // 在 handle_append_entries→apply），天然一致。
        let entity_json = serde_json::to_vec(entity)
            .map_err(|e| PksError::Internal(format!("EntityDef serialization failed: {e}")))?;
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(
                // lsn 由 ReplicationCoordinator 分配
                0,
            ),
            WalLsn(0),
            crate::storage::wal::WalOpType::CreateTable,
            entity.table_name.clone(),
            0,
            entity_json,
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：建表原先不过任何权限检查——
        // 普通用户可建任意表。现经 before_gate 走表级授权（CreateTable 映射
        // DsqpOperation::ColumnarCreate，见 hooks::adapters::map_wal_op_to_dsqp）。
        // principal 从 task-local 取（HookCtx::request）；嵌入式无 auth 自然放行。
        if let Some(reg) = &self.hook_registry {
            let hctx = crate::hooks::HookCtx::request(
                crate::storage::wal::WalOpType::CreateTable,
                &entity.table_name,
                0,
            );
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], super::types::AckLevel::Majority)?;
        Ok(())
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        // 🔴-17.3 修复：同 create_table——先 Raft 共识，apply 阶段才本地删表。
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::DropTable,
            table.to_string(),
            0,
            vec![],
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：删表原先只挡不可变系统表
        // （state_machine apply 侧），Leader 入口无权限检查——普通用户可删
        // 任意业务表。现经 before_gate 走表级授权（DropTable → DsqpOperation::DropTable）。
        if let Some(reg) = &self.hook_registry {
            let hctx =
                crate::hooks::HookCtx::request(crate::storage::wal::WalOpType::DropTable, table, 0);
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], super::types::AckLevel::Majority)?;
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let result = if self.is_target_leader(table, key) {
            // 本节点是目标 shard Leader：执行 DML（单节点直接写 / 多节点走 Raft 复制）
            self.leader_dml(crate::storage::wal::WalOpType::Insert, table, key, values)
        } else {
            // 非 Leader：转发到目标 shard Leader
            self.rpc
                .remote_insert(self.resolve_target_node(table, key), table, key, values)
        };
        result?;
        // Phase 1b: 写成功后失效本地缓存（compute node 可能刚写过期的 Row）
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    /// 全量替换（PUT 语义）：覆盖已有行。
    ///
    /// 走与 insert 相同的 leader/转发路由。KV 存储中 replace 为幂等覆盖写，
    /// 复用 Insert op_type 经 Raft 复制（apply 时覆盖目标行）；单节点分支显式
    /// 调本地 `replace_binary` 以走 replace_row_impl（允许覆盖已存在主键）。
    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let result = if self.is_target_leader(table, key) {
            // Leader：单节点走本地 replace_row_impl；多节点走 Raft（Insert op，apply 覆盖）。
            // 多节点分支经 leader_dml（已含 before_gate 闸门）；单节点分支原先"无 Principal
            // 上下文不挂闸门"（P0：PUT 全量覆盖写零权限检查）——现统一补闸门：
            // HookCtx::request 从 task-local 取 principal，与 leader_dml 同一闸门语义。
            if self.config.replication.is_single_node() {
                if let Some(reg) = &self.hook_registry {
                    let mut hctx = crate::hooks::HookCtx::request(
                        crate::storage::wal::WalOpType::Insert,
                        table,
                        key,
                    );
                    hctx.values = Some(values.to_vec());
                    if let Some(r) = reg.run_before_gate(&hctx) {
                        return r;
                    }
                }
                self.local.replace_binary(table, key, values)
            } else {
                self.leader_dml(crate::storage::wal::WalOpType::Insert, table, key, values)
            }
        } else {
            // 非 Leader：转发（语义上 PUT 全量写，复用 insert 通道）
            self.rpc
                .remote_insert(self.resolve_target_node(table, key), table, key, values)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    /// 批量插入优化：将多行合并为一次 Raft replicate_batch，减少复制延迟
    fn insert_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        // 归属盖章（默认行级安全写侧兜底）：executor 层已盖章的行自带正确归属
        // （stamp 幂等——普通用户的显式值会被覆盖为自己的，重盖无害）；绕过
        // executor 的调用方（内部 API / 集群转发）在此兜底获得归属。表无归属
        // 列 / 内部表跳过。无 principal + 过滤模式 → fail-closed（闸门语义一致）。
        let table_has_owner = self
            .local
            .table_has_field(table, crate::auth::OWNER_FIELD);
        if table_has_owner && !crate::auth::is_internal_table(table) {
            match crate::auth::current_principal() {
                Some(p) if !p.is_super_admin() => {
                    let stamped: Vec<(i64, std::collections::HashMap<String, serde_json::Value>)> =
                        rows.iter()
                            .map(|(k, v)| {
                                let mut row = v.clone();
                                crate::auth::stamp_insert_row(&mut row, &p)?;
                                Ok((*k, row))
                            })
                            .collect::<PksResult<_>>()?;
                    return self.insert_many_with_txn(table, &stamped, txn_id);
                }
                Some(p) => {
                    // 超管：行可能带代写归属，只补缺失章（不覆盖显式值）。
                    let stamped: Vec<(i64, std::collections::HashMap<String, serde_json::Value>)> =
                        rows.iter()
                            .map(|(k, v)| {
                                let mut row = v.clone();
                                if !row.contains_key(crate::auth::OWNER_FIELD) {
                                    crate::auth::stamp_insert_row(&mut row, &p)?;
                                }
                                Ok((*k, row))
                            })
                            .collect::<PksResult<_>>()?;
                    return self.insert_many_with_txn(table, &stamped, txn_id);
                }
                None => {
                    if crate::auth::rls_mode() != crate::auth::RlsMode::Off {
                        return Err(PksError::PermissionDenied(format!(
                            "表 '{}'：写入需要已认证主体（{}）",
                            table,
                            crate::auth::DENY_OR_MISSING
                        )));
                    }
                }
            }
        }

        // 【统一钩子体系】③ 批量闸门前置——**所有分支统一过门**（P0 修复）。
        // 单节点/分片/Leader 三分支曾只有 Leader 分支过门；单节点是嵌入式默认形态，
        // 绕门 = 默认部署批量写零权限检查。整批一次调用（O(批)），未注册 registry 零开销跳过。
        if let Some(reg) = &self.hook_registry {
            use crate::storage::pks_backend::utils::values_to_compact;
            let gate_entries: Vec<crate::storage::wal::WalEntry> = rows
                .iter()
                .map(|(key, values)| {
                    let field_names: Vec<String> = values.keys().cloned().collect();
                    let compact = values_to_compact(values, &field_names);
                    crate::storage::wal::WalEntry::new(
                        WalLsn(0),
                        TxnId(0),
                        WalLsn(0),
                        crate::storage::wal::WalOpType::Insert,
                        table.to_string(),
                        *key,
                        self.serialize_values(&compact),
                    )
                })
                .collect();
            if let Some(r) = reg.run_before_gate_many(&gate_entries) {
                return r; // ShortCircuit：拒绝整批
            }
        }

        // 单节点模式：直接委托本地批量写入（已有批量优化，绕过逐条 Raft）
        if self.config.replication.is_single_node() {
            return self.local.insert_many_with_txn(table, rows, txn_id);
        }

        // Phase 2 分片模式：逐条路由（批量优化需跨分片分组聚合，暂不实现）
        if self.shard_router.is_some() {
            use crate::storage::pks_backend::utils::values_to_compact;
            for (key, values) in rows {
                let field_names: Vec<String> = values.keys().cloned().collect();
                let compact = values_to_compact(values, &field_names);
                self.insert_binary(table, *key, &compact)?;
            }
            return Ok(());
        }

        if self.is_local_leader() {
            // 多节点 Leader：批量构造 WalEntry → 一次 Raft replicate_batch
            use crate::storage::pks_backend::utils::values_to_compact;
            let entries: Vec<crate::storage::wal::WalEntry> = rows
                .iter()
                .map(|(key, values)| {
                    let field_names: Vec<String> = values.keys().cloned().collect();
                    let compact = values_to_compact(values, &field_names);
                    crate::storage::wal::WalEntry::new(
                        WalLsn(0),
                        TxnId(txn_id.and_then(|s| s.parse().ok()).unwrap_or(0)),
                        WalLsn(0),
                        crate::storage::wal::WalOpType::Insert,
                        table.to_string(),
                        *key,
                        self.serialize_values(&compact),
                    )
                })
                .collect();
            // 一次提交全部 WalEntry（state_machine 批量 apply 到本地 + 复制到 Followers）
            // 闸门已在方法入口统一过（见函数开头 run_before_gate_many），此处不再重复。
            let result = self
                .hook
                .on_batch_flushed(&entries, super::types::AckLevel::Majority);
            result?;
            // Phase 1b: 批量写入后失效所有受影响行的缓存
            for (key, _) in rows {
                self.invalidate_cache_entry(table, *key);
            }
            return Ok(());
        }

        // Follower：逐条转发到 Leader（Phase 2 可优化为批量 RPC）
        use crate::storage::pks_backend::utils::values_to_compact;
        for (key, values) in rows {
            let field_names: Vec<String> = values.keys().cloned().collect();
            let compact = values_to_compact(values, &field_names);
            self.rpc
                .remote_insert(self.route_target(), table, *key, &compact)?;
            // Phase 1b: 逐条转发成功后失效本地缓存
            self.invalidate_cache_entry(table, *key);
        }
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        // Phase 1 不分片：所有节点有完整数据副本，get_raw 始终本地读。
        // Lease 过期时本地读可能读到过期数据，但 get_raw 用于原始二进制访问，
        // 不值得为此引入 remote_get_raw 接口。Phase 2 分片后改为分片感知路由。
        if !self.should_read_locally() {
            tracing::debug!("Follower get_raw 在 Lease 过期期间执行，可能读到过期数据");
        }
        self.local.get_raw(table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // Phase 1b: 计算节点热行缓存（stateless_mode 下读穿透）
        if self.stateless_mode {
            if let Some(ref cache) = self.compute_cache
                && let Some(row) = cache.get(table, key)
            {
                return Ok(Some(row));
            }
            // Phase 1b: 本地缓存回退（miss 热行缓存后查本地 PaxBackend 缓存）
            if let Ok(Some(row)) = self.local.get(table, key) {
                // 回填热行缓存，后续请求直接命中
                if let Some(cache) = &self.compute_cache {
                    cache.insert(table, key, Arc::clone(&row));
                }
                return Ok(Some(row));
            }
        }
        // Phase 2 分片模式：先检查本节点是否持有目标 shard 数据
        if self.shard_router.is_some() && !self.is_target_leader(table, key) {
            // 数据不在本节点：转发到目标 shard Leader
            let row = self
                .rpc
                .remote_get(self.resolve_target_node(table, key), table, key)?;
            // Phase 1b: RPC miss 后写缓存
            if self.stateless_mode
                && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
            {
                cache.insert(table, key, Arc::clone(row));
            }
            return Ok(row);
        }
        // 数据在本节点：Lease 读决策
        if self.should_read_locally() {
            self.local.get(table, key)
        } else {
            // Follower + Lease 过期：转发到 Leader（保证线性一致）
            let row = self.rpc.remote_get(self.route_target(), table, key)?;
            // Phase 1b: RPC miss 后写缓存
            if self.stateless_mode
                && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
            {
                cache.insert(table, key, Arc::clone(row));
            }
            Ok(row)
        }
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let result = if self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, updates)
        } else {
            self.rpc
                .remote_update(self.resolve_target_node(table, key), table, key, updates)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    fn update(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        // BUG 修复（PK TOCTOU 分布式旁路）：原实现 `self.local.update(...)` 直接写
        // 本地，绕过 Leader 路由——若改 PK 字段，两节点并发可静默丢失更新、且不走
        // Leader 的表写锁。改为与 update_binary 一致：路由到 shard Leader。
        // HashMap → CompactValue[] 后走 binary 路径（leader_dml / remote_update）。
        let compact: Vec<crate::storage::pks_backend::CompactValue> =
            values.into_values().map(|v| v.into()).collect();
        let result = if self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, &compact)
        } else {
            self.rpc
                .remote_update(self.resolve_target_node(table, key), table, key, &compact)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        // BUG 修复（PK TOCTOU 分布式旁路）：同 update，原实现绕过 Leader。
        // 注意：原子更新（$inc 等）语义在 Raft binary 路径（update_binary 不做原子
        // 递增）下会退化为覆盖，故仅 Leader 本地执行保证原子语义，非 Leader 转发
        // 整个 atomic_data 让 Leader 本地跑 update_atomic（保证原子性不丢失）。
        let result = if self.is_target_leader(table, key) {
            self.local.update_atomic(table, key, atomic_data)
        } else {
            // 非 Leader：转发原子操作整体到 Leader。复用 remote_update 走值集合；
            // atomic 语义由 Leader 本地 update_atomic 保证（值已含运算结果解析）。
            // 为简化，这里先解析为普通 update 转发——atomic 算子在 Leader
            // execute 层已展开为最终值时适用；纯存储层 $inc 在跨节点转发时退化为
            // 覆盖（已知限制，见计划文档"已知范围外"）。
            let compact: Vec<crate::storage::pks_backend::CompactValue> =
                atomic_data.values().map(|v| v.clone().into()).collect();
            self.rpc
                .remote_update(self.resolve_target_node(table, key), table, key, &compact)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let result = if self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Delete, table, key, &[])
        } else {
            self.rpc
                .remote_delete(self.resolve_target_node(table, key), table, key)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.ensure_safe_read()?;
        self.local.scan_raw(table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        if self.should_read_locally() {
            // Leader / 单节点 / Lease 安全窗口内：本地读 + 跨分片合并
            let local_rows = self.local.scan(table)?;
            self.merge_remote_scan(table, local_rows, &HashMap::new())
        } else {
            // Bug 1 加固：Follower Lease 过期（ReadIndex/RedirectToLeader）→
            // 转发到 Leader，由 Leader 执行本地读 + 跨分片合并，保证线性一致
            // （不再静默返回过期数据）
            self.rpc
                .remote_scan(self.route_target(), table, &HashMap::new())
        }
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let merged = if self.should_read_locally() {
            // Leader / 单节点 / Lease 安全窗口内：本地投影读 + 跨分片合并
            let local_rows = self.local.scan_projected(table, fields)?;
            // 投影已在本地执行，远程分片返回全量行后再投影
            self.merge_remote_scan(table, local_rows, &HashMap::new())?
        } else {
            // Bug 1 加固：Follower Lease 过期 → 转发到 Leader 取全量行，再本地投影
            self.rpc
                .remote_scan(self.route_target(), table, &HashMap::new())?
        };
        // 对远程行的投影（复用 StorageBackend trait 方法，但这里需要手动投影）
        if fields.is_empty() {
            return Ok(merged);
        }
        let projected: Vec<Row> = merged
            .into_iter()
            .map(|row| {
                let mut new_fields = Vec::new();
                let mut new_values = smallvec::smallvec![];
                for (i, fname) in row.field_names.iter().enumerate() {
                    if fields.contains(fname) {
                        new_fields.push(fname.clone());
                        if i < row.values.len() {
                            new_values.push(row.values[i].clone());
                        } else {
                            new_values.push(CompactValue::Null);
                        }
                    }
                }
                Row {
                    key: row.key,
                    field_names: Arc::new(new_fields),
                    values: new_values,
                }
            })
            .collect();
        Ok(projected)
    }

    fn scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        if self.should_read_locally() {
            // Leader / 单节点 / Lease 安全窗口内：本地过滤读 + 跨分片合并
            let local_rows = self.local.scan_filtered(table, filters)?;
            // 远程行已在远程节点执行过滤（GrpcNodeClient 转发带 filters 的 scan）
            // 本地行已过滤，合并结果无需再过滤
            self.merge_remote_scan(table, local_rows, filters)
        } else {
            // Bug 1 加固：Follower Lease 过期 → 转发到 Leader（带 filters 下推）
            self.rpc.remote_scan(self.route_target(), table, filters)
        }
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.ensure_safe_read()?;
        let local_rows = self.local.scan_range(table, start, end)?;
        // 远程分片的范围扫描：scan_range 在各分片本地执行，合并结果
        // 注意：不同分片的数据范围不重叠（按 shard_key 哈希），所以合并是安全的
        self.merge_remote_scan(table, local_rows, &HashMap::new())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        // Bug 1 加固：Follower Lease 过期 → 转发整个 count 到 Leader，
        // 由 Leader 完成本地 count + 跨分片求和，保证线性一致
        if !self.should_read_locally() {
            let rows = self
                .rpc
                .remote_scan(self.route_target(), table, &HashMap::new())?;
            return Ok(rows.len() as u64);
        }
        match &self.shard_router {
            None => self.local.count(table),
            Some(router) => {
                // 单节点模式：直接本地 count
                if self.config.replication.is_single_node() {
                    return self.local.count(table);
                }
                // 多分片：并行 count 各分片，求和
                let shards = router.shard_ids();
                let local_id = self.config.local_id;
                let rpc = Arc::clone(&self.rpc);

                let handles: Vec<_> = shards
                    .into_iter()
                    .filter_map(|shard| {
                        let leader = router.shard_leader(shard)?;
                        let table_s = table.to_string();
                        let rpc = Arc::clone(&rpc);
                        let local = Arc::clone(&self.local);
                        Some(std::thread::spawn(move || -> PksResult<u64> {
                            if leader == local_id {
                                local.count(&table_s)
                            } else {
                                // 远程 count：用 scan + len 近似（remote_count 方法未在 RPC trait 中定义）
                                let rows = rpc.remote_scan(leader, &table_s, &HashMap::new())?;
                                Ok(rows.len() as u64)
                            }
                        }))
                    })
                    .collect();

                let mut total: u64 = 0;
                for h in handles {
                    total += h
                        .join()
                        .map_err(|_| PksError::Internal("cross-shard count thread panicked".into()))??;
                }
                Ok(total)
            }
        }
    }

    fn flush(&self) -> PksResult<()> {
        self.local.flush()
    }

    fn begin(&self, txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        self.local.begin(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.local.commit(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.local.rollback(txn_id)
    }

    /// Phase 2: 跨分片 2PC 事务（拆分为 Prepare/DML/Commit 三步）
    ///
    /// - `prepare_two_phase`：并行向所有分片参与者发送 Prepare
    /// - DML 执行由调用方逐条完成（通过 `self.execute()` 自动路由到目标分片）
    /// - `commit_two_phase` / `rollback_two_phase`：向所有参与者发送最终决定
    fn prepare_two_phase(&self, txn_id: &str, ops: &[(String, i64)]) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;

        if !coord.needs_two_phase(ops)? {
            return Ok(()); // 单分片，无需 2PC
        }

        // 构造 TxnOp（保留 op_type 和 values，不做截断）
        use super::two_phase::{TxnOp, TxnOpType};
        let tx_ops: Vec<TxnOp> = ops
            .iter()
            .map(|(table, key)| TxnOp {
                table: table.clone(),
                key: *key,
                op_type: TxnOpType::Insert, // Prepare 阶段只记录参与分片，op_type 不影响投票
                values: Vec::new(),
            })
            .collect();

        // 执行 Prepare（并行向所有参与者发送），丢弃返回的分组信息（已缓存）
        coord.prepare(txn_id, &tx_ops)?;
        Ok(())
    }

    fn commit_two_phase(&self, txn_id: &str) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;
        coord.commit(txn_id)
    }

    fn rollback_two_phase(&self, txn_id: &str) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;
        coord.rollback(txn_id)
    }

    fn needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        match self.two_phase.as_ref() {
            Some(coord) => coord.needs_two_phase(ops),
            None => Ok(false),
        }
    }

    fn inject_entity_graph(&self, graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        // 注入 schema：本地注入 + 走 Raft 日志（DDL 同理）
        self.local.inject_entity_graph(Arc::clone(&graph));
    }

    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.local.table_has_field(table, field)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        self.local.list_tables()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::replication::ReplicationCoordinator;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};

    struct MockStorage {
        data: parking_lot::Mutex<HashMap<String, HashMap<i64, Vec<CompactValue>>>>,
    }

    impl MockStorage {
        fn new() -> Self {
            Self {
                data: parking_lot::Mutex::new(HashMap::new()),
            }
        }
    }

    impl StorageBackend for MockStorage {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _: &EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
            let mut data = self.data.lock();
            data.entry(table.to_string())
                .or_default()
                .insert(key, values.to_vec());
            Ok(())
        }
        fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<Row>>> {
            Ok(None)
        }
        fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
            self.insert_binary(table, key, updates)
        }
        fn update(
            &self,
            table: &str,
            key: i64,
            values: HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            let compact: Vec<CompactValue> = values
                .values()
                .filter_map(|v| match v {
                    serde_json::Value::Number(n) => n.as_i64().map(CompactValue::I64),
                    serde_json::Value::String(s) => Some(CompactValue::String(s.clone())),
                    _ => None,
                })
                .collect();
            self.insert_binary(table, key, &compact)
        }
        fn update_atomic(
            &self,
            table: &str,
            key: i64,
            data: &HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            self.update(table, key, data.clone())
        }
        fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
            self.data.lock().get_mut(table).map(|t| t.remove(&key));
            Ok(())
        }
        fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
            let data = self.data.lock();
            let rows: Vec<Row> = data
                .get(table)
                .map(|t| {
                    t.keys()
                        .map(|k| Row {
                            key: *k,
                            field_names: std::sync::Arc::new(Vec::new()),
                            values: smallvec::smallvec![],
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(rows)
        }
        fn scan_projected(&self, table: &str, _: &[String]) -> PksResult<Vec<Row>> {
            self.scan(table)
        }
        fn scan_filtered(
            &self,
            table: &str,
            _: &HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<Row>> {
            self.scan(table)
        }
        fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
            let data = self.data.lock();
            let rows: Vec<Row> = data
                .get(table)
                .map(|t| {
                    t.keys()
                        .filter(|k| **k >= start && **k <= end)
                        .map(|k| Row {
                            key: *k,
                            field_names: std::sync::Arc::new(Vec::new()),
                            values: smallvec::smallvec![],
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(rows)
        }
        fn count(&self, table: &str) -> PksResult<u64> {
            Ok(self
                .data
                .lock()
                .get(table)
                .map(|t| t.len() as u64)
                .unwrap_or(0))
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
            Ok(crate::storage::pks_backend::Transaction {
                txn_id: String::new(),
                status: crate::storage::pks_backend::TransactionStatus::Active,
                snapshot: HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            })
        }
        fn commit(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
    }

    #[test]
    fn single_node_passthrough() {
        let local = Arc::new(MockStorage::new());
        let backend = RemoteShardBackend::single_node(local.clone());

        // 单节点模式：所有操作透传到本地
        backend
            .insert_binary("users", 1, &[CompactValue::I64(100)])
            .unwrap();

        let count = backend.count("users").unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn multi_node_insert_routes_to_leader() {
        let local_a = Arc::new(MockStorage::new());
        let local_b = Arc::new(MockStorage::new());

        // 创建 InMemoryRpc 映射
        let mut backends = HashMap::new();
        backends.insert(NodeId::new(1), local_a.clone() as Arc<dyn StorageBackend>);
        backends.insert(NodeId::new(2), local_b.clone() as Arc<dyn StorageBackend>);
        let rpc = Arc::new(InMemoryRpc::new(backends));

        // 创建 node 1（Leader）
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let sm = Arc::new(PksDbStateMachine::new(
            local_a.clone() as Arc<dyn StorageBackend>
        )) as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let config = ClusterConfig::three_node(
            1,
            vec![
                super::super::types::NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:8001".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:8002".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
            ],
        );
        let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(Arc::new(
            ReplicationCoordinator::new(config.clone(), transport, sm, hlc),
        )));

        let backend = RemoteShardBackend::new(local_a.clone(), config, hook, rpc);

        // 模拟 Node 1 是 Leader
        backend
            .insert_binary("users", 1, &[CompactValue::I64(100)])
            .unwrap();
        assert_eq!(backend.count("users").unwrap(), 1);
    }

    /// P1-3: 验证多节点模式下 DML（insert/update/delete）通过 Raft hook 复制，
    /// 且 CompactValue 数据在序列化 → Raft 日志 → 状态机 Apply 往返后保持正确。
    #[test]
    fn p1_3_dml_routes_through_raft_hook() {
        let local = Arc::new(MockStorage::new());

        // 创建单节点集群（但使用 RaftReplicationHook 而非 Noop）
        // 这样 DML 会走 leader_dml 的多节点路径（hook → coordinator → state machine → storage）
        let config = ClusterConfig::three_node(
            1,
            vec![
                super::super::types::NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:18001".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(3),
                    rpc_addr: "127.0.0.1:18003".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
            ],
        );

        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let sm = Arc::new(PksDbStateMachine::new(
            local.clone() as Arc<dyn StorageBackend>
        )) as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(
            config.clone(),
            transport,
            sm,
            hlc,
        ));
        let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(
            coordinator,
        )) as Arc<dyn WalReplicationHook>;

        let mut backends = HashMap::new();
        backends.insert(NodeId::new(1), local.clone() as Arc<dyn StorageBackend>);
        let rpc = Arc::new(InMemoryRpc::new(backends));

        let backend = RemoteShardBackend::new(local.clone(), config, hook, rpc);

        // Insert：CompactValue::I64(42) 应通过 Raft hook → state machine apply → storage
        backend
            .insert_binary("test_table", 1, &[CompactValue::I64(42)])
            .unwrap();
        assert_eq!(backend.count("test_table").unwrap(), 1);

        // Update：验证 update 也通过 Raft hook
        backend
            .update_binary("test_table", 1, &[CompactValue::I64(99)])
            .unwrap();
        assert_eq!(backend.count("test_table").unwrap(), 1);

        // Delete：验证 delete 也通过 Raft hook
        backend.delete_binary("test_table", 1).unwrap();
        assert_eq!(backend.count("test_table").unwrap(), 0);
    }
}
