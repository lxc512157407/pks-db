//! WAL 复制 Hook — 接入 GroupCommitWal 攒批 → Raft 复制 Pipeline
//!
//! 遵循 [plans/分布式.md Phase 1 单层攒批原则](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! `ReplicatedWal` 是 `GroupCommitWal` 的装饰器，在 WAL 攒批完成后触发 Raft 复制：
//!
//! ```text
//! 现有攒批循环（每个 max_wait 窗口）：
//!   collect_batch → 批量写本地 WAL → fsync → 通知调用方
//!
//! 加 Raft 后（同一窗口，同一个 batch）：
//!   collect_batch → 批量写本地 WAL（即 Raft Log）─┐
//!                   ├ 并行 ─→ 等 majority ACK → 通知调用方
//!                   └→ 发 AppendEntries 给 Followers（不攒批）
//! ```
//!
//! 一个窗口攒出来的 batch 同时做两件事：写本地 fsync + 发 AppendEntries。
//! fsync 与网络复制**并行**，总延迟 = `max(T_fsync, T_rtt)`。

use std::collections::HashMap;
use std::sync::Arc;

use super::replication::ReplicationCoordinator;
use super::types::AckLevel;
use crate::error::PksResult;
use crate::storage::wal::{WalEntry, WalOpType};

/// WAL 复制 Hook trait
///
/// 在 WAL 攒批 fsync 完成后被调用，用于触发 Raft 复制。
pub trait WalReplicationHook: Send + Sync {
    /// 处理一批已 fsync 的 WalEntries
    ///
    /// `ack_level` 决定是否阻塞等待 majority ACK。
    fn on_batch_flushed(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<()>;

    /// 当前节点是否是 Leader（P1-4 接入 LeaderRedirect 使用）
    ///
    /// 默认实现为 `true`（单节点 / Noop hook 场景）。
    /// RaftReplicationHook 覆盖为查询 coordinator.is_leader()。
    fn is_leader(&self) -> bool {
        true
    }

    /// 获取 Leader 的 RPC 地址（用于客户端重定向）
    ///
    /// 默认实现为 `None`（无 Leader 信息）。
    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        None
    }
}

/// Raft 复制 Hook — 将 WAL 攒批输出转发到 ReplicationCoordinator
pub struct RaftReplicationHook {
    coordinator: Arc<ReplicationCoordinator>,
    /// C3: Multi-Raft 分片协调器（shard_id → coordinator）
    /// None = 单 group 模式（所有写入走 coordinator）
    /// Some = Multi-Raft 模式（按 shard 分发到不同 coordinator）
    shard_coordinators: Option<HashMap<super::shard_router::ShardId, Arc<ReplicationCoordinator>>>,
    /// C3: 分片路由器（用于计算 entry 属于哪个 shard）
    shard_router: Option<Arc<super::shard_router::ShardRouter>>,
    /// 表级 AckLevel 配置（用于 per_table_ack 路由）
    per_table_ack: HashMap<String, AckLevel>,
    /// 全局默认 AckLevel
    default_ack: AckLevel,
    /// D3: shard 写入计数回调（每次复制成功后调用，供自动 split 判定热度）。
    /// 注入后 `on_batch_flushed` 在每个 shard 复制成功后调一次。
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    shard_write_cb: Option<Arc<dyn Fn(super::shard_router::ShardId) + Send + Sync>>,
    /// D9: CDC 事件回调（每次批次复制成功后调用，供 cdc_manager fan-out 变更事件）。
    /// 接收完整的 WalEntry 切片，回调内部转为 CdcEvent 并调 fan_out_changeset。
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    cdc_cb: Option<Arc<dyn Fn(&[WalEntry]) + Send + Sync>>,
}

impl RaftReplicationHook {
    pub fn new(coordinator: Arc<ReplicationCoordinator>) -> Self {
        Self {
            coordinator,
            shard_coordinators: None,
            shard_router: None,
            per_table_ack: HashMap::new(),
            default_ack: AckLevel::Majority,
            shard_write_cb: None,
            cdc_cb: None,
        }
    }

    /// C3: Multi-Raft 模式 — 注入分片协调器和路由器
    pub fn with_multi_raft(
        mut self,
        shard_coordinators: HashMap<super::shard_router::ShardId, Arc<ReplicationCoordinator>>,
        shard_router: Arc<super::shard_router::ShardRouter>,
    ) -> Self {
        self.shard_coordinators = Some(shard_coordinators);
        self.shard_router = Some(shard_router);
        self
    }

    /// D3: 注入 shard 写入计数回调（每次复制成功后调用，供自动 split 判定热度）
    pub fn with_shard_write_callback(
        mut self,
        cb: Arc<dyn Fn(super::shard_router::ShardId) + Send + Sync>,
    ) -> Self {
        self.shard_write_cb = Some(cb);
        self
    }

    /// D9: 注入 CDC 事件回调（每次批次复制成功后调用，供 cdc_manager fan-out）
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    pub fn with_cdc_callback(mut self, cb: Arc<dyn Fn(&[WalEntry]) + Send + Sync>) -> Self {
        self.cdc_cb = Some(cb);
        self
    }

    /// 注入表级 AckLevel 配置（builder 链式，配合 with_multi_raft 使用）
    pub fn with_ack_levels(
        mut self,
        per_table_ack: HashMap<String, AckLevel>,
        default_ack: AckLevel,
    ) -> Self {
        self.per_table_ack = per_table_ack;
        self.default_ack = default_ack;
        self
    }

    /// 注入表级 AckLevel 配置
    pub fn with_ack_config(
        coordinator: Arc<ReplicationCoordinator>,
        per_table_ack: HashMap<String, AckLevel>,
        default_ack: AckLevel,
    ) -> Self {
        Self {
            coordinator,
            shard_coordinators: None,
            shard_router: None,
            per_table_ack,
            default_ack,
            shard_write_cb: None,
            cdc_cb: None,
        }
    }

    /// 根据 batch 中涉及的表名，计算有效 AckLevel（取最严格级别 — 木桶效应）
    ///
    /// 实现 [plans/分布式.md §Phase 1] 的表级 AckLevel 配置：
    /// - 请求级覆盖 > 表级覆盖 > 全局默认
    /// - 跨表事务取最严格级别（strictest wins）
    fn resolve_ack_level(&self, entries: &[WalEntry], caller_ack: AckLevel) -> AckLevel {
        // 1. 收集 batch 中所有涉及的表名
        let tables: Vec<&str> = entries
            .iter()
            .filter(|e| !e.table.is_empty())
            .map(|e| e.table.as_str())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        if tables.is_empty() {
            return caller_ack;
        }

        // 2. 查询每张表的有效 AckLevel
        let mut effective = self.default_ack;
        for table in &tables {
            let table_ack = self
                .per_table_ack
                .get(*table)
                .copied()
                .unwrap_or(self.default_ack);
            effective = effective.stricter(table_ack);
        }

        // 3. 请求级直接覆盖表级（优先级：请求级 > 表级 > 全局默认）
        match caller_ack {
            AckLevel::Majority => AckLevel::Majority,
            AckLevel::Parallel => AckLevel::Parallel,
            AckLevel::LeaderOnly => {
                // 请求级 LeaderOnly 覆盖表级 Majority/Parallel → 告警降级
                if effective != AckLevel::LeaderOnly {
                    tracing::warn!(
                        tables = ?tables,
                        table_level = ?effective,
                        "request-level leaderonly overrides table-level config; batch data may be lost if leader crashes"
                    );
                }
                AckLevel::LeaderOnly
            }
        }
    }
}

impl WalReplicationHook for RaftReplicationHook {
    fn on_batch_flushed(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<()> {
        if entries.is_empty() {
            return Ok(());
        }

        // 过滤掉 Checkpoint 信号（不参与复制）
        let replicatable: Vec<WalEntry> = entries
            .iter()
            .filter(|e| {
                !(e.op_type == WalOpType::Checkpoint && e.data.is_empty() && e.table.is_empty())
            })
            .cloned()
            .collect();

        if replicatable.is_empty() {
            return Ok(());
        }

        // P1-1: 根据表名解析有效 AckLevel（per_table_ack 路由）
        let effective_ack = self.resolve_ack_level(&replicatable, ack_level);

        // C3: Multi-Raft 分发 — 按 shard 分组，各自转发到对应 coordinator
        if let (Some(shard_map), Some(router)) = (&self.shard_coordinators, &self.shard_router) {
            // D9: 批次复制前触发 CDC fan-out（Multi-Raft 路径）——先于消费 replicatable
            if let Some(ref cdc_cb) = self.cdc_cb {
                cdc_cb(&replicatable);
            }

            // 按 shard 分组 entries
            let mut by_shard: HashMap<super::shard_router::ShardId, Vec<WalEntry>> = HashMap::new();
            for entry in replicatable {
                let shard_id = router
                    .compute_shard_id(&entry.table, entry.key)
                    .unwrap_or(super::shard_router::ShardId::new(0));
                by_shard.entry(shard_id).or_default().push(entry);
            }

            // 每个 shard 独立 replicate（不同 shard 的写入走不同 Raft 日志，互不阻塞）
            for (shard_id, shard_entries) in by_shard {
                let coordinator = shard_map.get(&shard_id).unwrap_or(&self.coordinator);
                coordinator.replicate_batch(shard_entries, effective_ack)?;
                // D3: 复制成功后记录 shard 写入热度
                if let Some(ref cb) = self.shard_write_cb {
                    cb(shard_id);
                }
            }
            return Ok(());
        }

        // 单 group 模式：全部走默认 coordinator
        self.coordinator
            .replicate_batch(replicatable, effective_ack)
            .map(|_| {
                // D3: 单 group 也记录（shard_id=0）
                if let Some(ref cb) = self.shard_write_cb {
                    cb(super::shard_router::ShardId::new(0));
                }
            })?;
        // D9: 批次复制成功后触发 CDC fan-out（单 group 路径）
        if let Some(ref cdc_cb) = self.cdc_cb {
            cdc_cb(entries);
        }
        Ok(())
    }

    fn is_leader(&self) -> bool {
        self.coordinator.is_leader()
    }

    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.coordinator.leader_addr()
    }
}

/// 空操作 Hook（单节点模式或未启用复制时使用）
pub struct NoopReplicationHook;

impl WalReplicationHook for NoopReplicationHook {
    fn on_batch_flushed(&self, _entries: &[WalEntry], _ack_level: AckLevel) -> PksResult<()> {
        Ok(())
    }
}

/// 复制感知 WAL — GroupCommitWal 装饰器
///
/// 在 `GroupCommitWal` 之上叠加 Raft 复制能力：
/// 1. 写入请求先经过 `GroupCommitWal`（攒批 + fsync）
/// 2. fsync 完成后，触发 `WalReplicationHook` 进行 Raft 复制
/// 3. 根据 AckLevel 决定是否阻塞等待 majority ACK
///
/// **关键**：攒批只在 WAL 层发生一次。Raft 层使用 WAL 攒批输出的 batch，
/// 不做额外攒批。
pub struct ReplicatedWal {
    /// 底层 GroupCommitWal（已有攒批 + fsync）
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    /// 复制 Hook
    hook: Arc<dyn WalReplicationHook>,
    /// 默认 AckLevel
    default_ack_level: AckLevel,
}

impl ReplicatedWal {
    /// 创建复制感知 WAL
    pub fn new(
        wal: Arc<crate::storage::wal::GroupCommitWal>,
        hook: Arc<dyn WalReplicationHook>,
        default_ack_level: AckLevel,
    ) -> Self {
        Self {
            wal,
            hook,
            default_ack_level,
        }
    }

    /// 创建单节点模式（无复制，直接透传 GroupCommitWal）
    pub fn single_node(wal: Arc<crate::storage::wal::GroupCommitWal>) -> Self {
        Self {
            wal,
            hook: Arc::new(NoopReplicationHook),
            default_ack_level: AckLevel::LeaderOnly,
        }
    }

    /// 同步写入 WAL + Raft 复制
    ///
    /// 1. `GroupCommitWal::write()` 攒批 + fsync
    /// 2. fsync 完成后，Hook 触发 Raft 复制
    /// 3. `Majority` 级别：等待 majority ACK 后返回
    /// 4. `LeaderOnly` 级别：fsync 完成即返回，复制在后台继续
    pub fn write(&self, entry: WalEntry) -> std::io::Result<u64> {
        // 1. 写入 GroupCommitWal（攒批 + fsync）
        let lsn = self.wal.write(entry.clone())?;

        // 2. 触发复制（Majority 级别会阻塞等待 ACK）
        // 注意：这里 entry 已通过 WAL 攒批 fsync，
        // Hook 只负责将 batch 转发给 Raft 层
        self.hook
            .on_batch_flushed(&[entry], self.default_ack_level)
            .map_err(|e| std::io::Error::other(format!("Raft replication failed: {}", e)))?;

        Ok(lsn)
    }

    /// 异步写入 WAL（不等 fsync + 异步复制）
    ///
    /// 用于非关键路径（日志/埋点/监控指标）。
    pub fn write_async(&self, entry: WalEntry) -> std::io::Result<u64> {
        let lsn = self.wal.write_async(entry.clone())?;
        // 异步复制：不等待 ACK
        let _ = self.hook.on_batch_flushed(&[entry], AckLevel::LeaderOnly);
        Ok(lsn)
    }

    /// 批量异步写入 + 批量复制
    ///
    /// 一个 channel 交互 + 一次 Raft AppendEntries。
    pub fn write_batch_async(&self, entries: Vec<WalEntry>) -> std::io::Result<Vec<u64>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }

        // 1. 批量写入 GroupCommitWal（1 次 LSN 分配 + 1 次 channel 交互）
        let lsns = self.wal.write_batch_async(entries.clone())?;

        // 2. 批量触发复制（1 次 AppendEntries，复用同一 batch）
        let _ = self.hook.on_batch_flushed(&entries, self.default_ack_level);

        Ok(lsns)
    }

    /// 获取当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.wal.current_lsn()
    }

    /// 获取底层 WAL 引用
    pub fn inner(&self) -> &Arc<crate::storage::wal::GroupCommitWal> {
        &self.wal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::replication::ReplicationCoordinator;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::PassthroughTransport;
    use crate::distributed::types::ClusterConfig;
    use crate::storage::pks_backend::StorageBackend;
    use crate::storage::wal::{TxnId, WalLsn, WalOpType};

    // Mock storage（与 replication/ 模块中相同）
    struct MockStorage;
    impl StorageBackend for MockStorage {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _: &crate::entity::EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            _: &str,
            _: i64,
            _: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {
            Ok(None)
        }
        fn update_binary(
            &self,
            _: &str,
            _: i64,
            _: &[crate::storage::pks_backend::CompactValue],
        ) -> PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _: &str,
            _: i64,
            _: std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn update_atomic(
            &self,
            _: &str,
            _: i64,
            _: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {
            Ok(())
        }
        fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan(&self, _: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_projected(
            &self,
            _: &str,
            _: &[String],
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_filtered(
            &self,
            _: &str,
            _: &std::collections::HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_range(
            &self,
            _: &str,
            _: i64,
            _: i64,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn count(&self, _: &str) -> PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
            Ok(crate::storage::pks_backend::Transaction {
                txn_id: String::new(),
                status: crate::storage::pks_backend::TransactionStatus::Active,
                snapshot: std::collections::HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            isolation_level: crate::storage::pks_backend::IsolationLevel::default(),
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
    fn noop_hook_passthrough() {
        let hook = NoopReplicationHook;
        let entry = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        );
        hook.on_batch_flushed(&[entry], AckLevel::Majority).unwrap();
    }

    #[test]
    fn raft_hook_single_node() {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport)
            as Arc<dyn super::super::transport::ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = Arc::new(PksDbStateMachine::new(storage))
            as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(super::super::types::NodeId::new(1)));

        let coord = Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc));
        let hook = RaftReplicationHook::new(coord);

        let entries = vec![
            WalEntry::new(
                WalLsn(1),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "users".into(),
                1,
                vec![1],
            ),
            WalEntry::new(
                WalLsn(2),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "users".into(),
                2,
                vec![2],
            ),
        ];

        // 单节点模式：hook 应该成功转发到 coordinator（passthrough）
        hook.on_batch_flushed(&entries, AckLevel::Majority).unwrap();
    }

    #[test]
    fn raft_hook_filters_checkpoint() {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport)
            as Arc<dyn super::super::transport::ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
        let sm = Arc::new(PksDbStateMachine::new(storage))
            as Arc<dyn super::super::state_machine::RaftStateMachine>;
        let hlc = Arc::new(HlcClock::new(super::super::types::NodeId::new(1)));

        let coord = Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc));
        let hook = RaftReplicationHook::new(coord);

        // Checkpoint 信号应被过滤
        let checkpoint = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Checkpoint,
            String::new(),
            0,
            Vec::new(),
        );
        hook.on_batch_flushed(&[checkpoint], AckLevel::Majority)
            .unwrap();
    }
}
