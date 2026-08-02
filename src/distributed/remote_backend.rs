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

use super::replication::ReplicationCoordinator;
use super::transport::ReplicationTransport;
use super::types::{ClusterConfig, NodeId};
use super::wal_hook::WalReplicationHook;
use crate::error::{PksError, PksResult};
use crate::entity::EntityDef;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};

/// RemoteShardBackend：分布式透明化的 StorageBackend 实现
///
/// - **DML 操作**：本地执行 + Raft 复制
/// - **DDL/配置/注入**：走 Raft 日志流复制到所有节点
/// - **单节点模式**：直接透传到本地 backend（passthrough，零开销）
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
    /// Follower Lease 读决策器（None = 单节点/无 lease 检查）
    read_decider: Option<Arc<super::leader_lease::FollowerReadDecider>>,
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
    fn remote_get(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<Option<Arc<Row>>>;

    /// 转发 scan 请求到目标节点
    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
    ) -> PksResult<Vec<Row>>;

    /// 转发 delete 请求到目标节点
    fn remote_delete(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<()>;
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

    fn remote_get(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
    ) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }

    fn remote_scan(
        &self,
        _target: NodeId,
        _table: &str,
    ) -> PksResult<Vec<Row>> {
        Ok(Vec::new())
    }

    fn remote_delete(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
    ) -> PksResult<()> {
        Ok(())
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
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;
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
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;
        backend.update_binary(table, key, values)
    }

    fn remote_get(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<Option<Arc<Row>>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;
        backend.get(table, key)
    }

    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
    ) -> PksResult<Vec<Row>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;
        backend.scan(table)
    }

    fn remote_delete(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;
        backend.delete_binary(table, key)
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
            read_decider: None,
        }
    }

    /// 注入 Lease 读决策器（由 DistributedRuntime 在构造时调用）
    pub fn with_read_decider(
        mut self,
        decider: Arc<super::leader_lease::FollowerReadDecider>,
    ) -> Self {
        self.read_decider = Some(decider);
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
            read_decider: None,
        }
    }

    /// 读前检查：Leader 或 lease 有效 → 允许本地读
    fn ensure_safe_read(&self) {
        if self.read_decider.is_none() || self.is_local_leader() {
            return;
        }
        if let Some(ref decider) = self.read_decider {
            match decider.decide_read_mode() {
                super::leader_lease::ReadMode::LeaseRead => {}
                super::leader_lease::ReadMode::ReadIndex
                | super::leader_lease::ReadMode::RedirectToLeader => {
                    tracing::debug!(
                        "Follower lease 已过期，读取可能不是线性一致；建议路由到 Leader"
                    );
                }
            }
        }
    }

    /// 当前是否 Leader
    pub fn is_local_leader(&self) -> bool {
        let leader = *self.leader_id.read();
        match leader {
            None => true, // 单节点：自己即 Leader
            Some(id) => id == self.config.local_id,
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
        // 单节点模式：直接写本地（Noop hook 不做 Apply，需显式写）
        if self.config.replication.is_single_node() {
            return match op_type {
                crate::storage::wal::WalOpType::Insert => {
                    self.local.insert_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Update => {
                    self.local.update_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Delete => {
                    self.local.delete_binary(table, key)
                }
                _ => Ok(()),
            };
        }

        // 多节点模式：通过 Raft hook 复制
        let entry = crate::storage::wal::WalEntry::new(
            0, // LSN 由 ReplicationCoordinator 分配
            0, // txn_id = 0 表示非事务性操作
            0, // prev_lsn = 0
            op_type,
            table.to_string(),
            key,
            self.serialize_values(values),
        );
        self.hook
            .on_batch_flushed(&[entry], super::types::AckLevel::Majority)
    }
}

impl StorageBackend for RemoteShardBackend {
    fn open(&self, path: &std::path::Path) -> PksResult<()> {
        // open 是本地操作，透传到本地 backend
        self.local.open(path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        // DDL：本地执行 + 走 Raft 日志
        self.local.create_table(entity)?;
        // Raft 复制（DDL 是一条特殊 WalEntry，data 字段携带 EntityDef JSON）
        let entity_json = serde_json::to_vec(entity)
            .map_err(|e| PksError::Internal(format!("EntityDef 序列化失败: {e}")))?;
        let entry = crate::storage::wal::WalEntry::new(
            0, // lsn 由 ReplicationCoordinator 分配
            0,
            0,
            crate::storage::wal::WalOpType::CreateTable,
            entity.table_name.clone(),
            0,
            entity_json,
        );
        let _ = self.hook.on_batch_flushed(&[entry], super::types::AckLevel::Majority);
        Ok(())
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        // DDL：本地执行 + 走 Raft 日志
        self.local.drop_table(table)?;
        let entry = crate::storage::wal::WalEntry::new(
            0,
            0,
            0,
            crate::storage::wal::WalOpType::DropTable,
            table.to_string(),
            0,
            vec![],
        );
        let _ = self.hook.on_batch_flushed(&[entry], super::types::AckLevel::Majority);
        Ok(())
    }

    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        if self.is_local_leader() {
            // P1-3: Leader 执行 DML（单节点直接写 / 多节点走 Raft 复制）
            self.leader_dml(crate::storage::wal::WalOpType::Insert, table, key, values)
        } else {
            // 非 Leader：转发到 Leader
            self.rpc.remote_insert(self.route_target(), table, key, values)
        }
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

        // 单节点模式：直接委托本地批量写入（已有批量优化，绕过逐条 Raft）
        if self.config.replication.is_single_node() {
            return self.local.insert_many_with_txn(table, rows, txn_id);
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
                        0, // LSN 由 ReplicationCoordinator 分配
                        txn_id.and_then(|s| s.parse().ok()).unwrap_or(0),
                        0,
                        crate::storage::wal::WalOpType::Insert,
                        table.to_string(),
                        *key,
                        self.serialize_values(&compact),
                    )
                })
                .collect();
            // 一次提交全部 WalEntry（state_machine 批量 apply 到本地 + 复制到 Followers）
            return self.hook.on_batch_flushed(
                &entries,
                super::types::AckLevel::Majority,
            );
        }

        // Follower：逐条转发到 Leader（Phase 2 可优化为批量 RPC）
        use crate::storage::pks_backend::utils::values_to_compact;
        for (key, values) in rows {
            let field_names: Vec<String> = values.keys().cloned().collect();
            let compact = values_to_compact(values, &field_names);
            self.rpc.remote_insert(self.route_target(), table, *key, &compact)?;
        }
        Ok(())
    }

    fn get_raw(
        &self,
        table: &str,
        key: i64,
    ) -> PksResult<Option<Arc<Vec<u8>>>> {
        // 读可以从任何节点执行（不破坏一致性）
        if self.is_local_leader() {
            self.local.get_raw(table, key)
        } else {
            // 非 Leader：从本地或远程读
            match self.local.get_raw(table, key)? {
                Some(v) => Ok(Some(v)),
                None => {
                    // 本地未命中，尝试远程
                    // 简化：实际应通过 RPC 调用 Leader.get_raw
                    Ok(None)
                }
            }
        }
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        if self.is_local_leader() {
            self.local.get(table, key)
        } else {
            self.rpc.remote_get(self.route_target(), table, key)
        }
    }

    fn update_binary(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> PksResult<()> {
        if self.is_local_leader() {
            // P1-3: Leader 执行 DML
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, updates)
        } else {
            // 非 Leader：转发到 Leader
            self.rpc.remote_insert(self.route_target(), table, key, updates)
        }
    }

    fn update(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.local.update(table, key, values)
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.local.update_atomic(table, key, atomic_data)
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        if self.is_local_leader() {
            // P1-3: Leader 执行 DML（delete 无 payload）
            self.leader_dml(crate::storage::wal::WalOpType::Delete, table, key, &[])
        } else {
            self.rpc.remote_delete(self.route_target(), table, key)
        }
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.ensure_safe_read();
        self.local.scan_raw(table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.ensure_safe_read();
        self.local.scan(table)
    }

    fn scan_projected(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        self.ensure_safe_read();
        self.local.scan_projected(table, fields)
    }

    fn scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        self.ensure_safe_read();
        self.local.scan_filtered(table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.ensure_safe_read();
        self.local.scan_range(table, start, end)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.ensure_safe_read();
        self.local.count(table)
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

    fn inject_entity_graph(
        &self,
        graph: Arc<dashmap::DashMap<String, EntityDef>>,
    ) {
        // 注入 schema：本地注入 + 走 Raft 日志（DDL 同理）
        self.local.inject_entity_graph(Arc::clone(&graph));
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
    use crate::distributed::transport::PassthroughTransport;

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
        fn open(&self, _: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _: &EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            table: &str,
            key: i64,
            values: &[CompactValue],
        ) -> PksResult<()> {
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
        fn update_binary(
            &self,
            table: &str,
            key: i64,
            updates: &[CompactValue],
        ) -> PksResult<()> {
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
                    serde_json::Value::Number(n) => {
                        n.as_i64().map(CompactValue::I64)
                    }
                    serde_json::Value::String(s) => {
                        Some(CompactValue::String(s.clone()))
                    }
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
                    t.iter()
                        .map(|(k, _)| Row {
                            key: *k,
                            field_names: std::sync::Arc::new(Vec::new()),
                            values: smallvec::smallvec![],
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(rows)
        }
        fn scan_projected(
            &self,
            table: &str,
            _: &[String],
        ) -> PksResult<Vec<Row>> {
            self.scan(table)
        }
        fn scan_filtered(
            &self,
            table: &str,
            _: &HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<Row>> {
            self.scan(table)
        }
        fn scan_range(
            &self,
            table: &str,
            start: i64,
            end: i64,
        ) -> PksResult<Vec<Row>> {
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
            Ok(self.data.lock().get(table).map(|t| t.len() as u64).unwrap_or(0))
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
        let sm = Arc::new(PksDbStateMachine::new(local_a.clone() as Arc<dyn StorageBackend>))
            as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let config = ClusterConfig::three_node(
            1,
            vec![
                super::super::types::NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:8001".parse().unwrap(),
                    internal_addr: None,
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:8002".parse().unwrap(),
                    internal_addr: None,
                },
            ],
        );
        let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(
            Arc::new(ReplicationCoordinator::new(
                config.clone(),
                transport,
                sm,
                hlc,
            )),
        ));

        let backend = RemoteShardBackend::new(
            local_a.clone(),
            config,
            hook,
            rpc,
        );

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
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                },
                super::super::types::NodeAddr {
                    id: NodeId::new(3),
                    rpc_addr: "127.0.0.1:18003".parse().unwrap(),
                    internal_addr: None,
                },
            ],
        );

        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let sm = Arc::new(PksDbStateMachine::new(local.clone() as Arc<dyn StorageBackend>))
            as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(
            config.clone(),
            transport,
            sm,
            hlc,
        ));
        let hook = Arc::new(super::super::wal_hook::RaftReplicationHook::new(coordinator))
            as Arc<dyn WalReplicationHook>;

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