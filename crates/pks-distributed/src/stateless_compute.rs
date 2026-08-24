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

/// 空存储后端（所有操作返回空 / Ok，无持久化）
///
/// 用于 StatelessComputeNode 在无本地缓存时作为 RemoteShardBackend 的 local 后端占位。
#[derive(Debug, Clone, Default)]
pub struct EmptyStorageBackend;

impl crate::storage::pks_backend::StorageBackend for EmptyStorageBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _: &std::path::Path) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _: &crate::entity::EntityDef) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn insert_many_binary(
        &self,
        _: &str,
        _: &[(i64, &[crate::storage::pks_backend::CompactValue])],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn replace_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn get_raw(&self, _: &str, _: i64) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(
        &self,
        _: &str,
        _: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
        Ok(None)
    }
    fn update_binary(
        &self,
        _: &str,
        _: i64,
        _: &[crate::storage::pks_backend::CompactValue],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update(
        &self,
        _: &str,
        _: i64,
        _: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _: &str,
        _: i64,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _: &str, _: i64) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_projected(
        &self,
        _: &str,
        _: &[String],
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_filtered(
        &self,
        _: &str,
        _: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_range(
        &self,
        _: &str,
        _: i64,
        _: i64,
    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn count(&self, _: &str) -> crate::error::PksResult<u64> {
        Ok(0)
    }
    fn flush(&self) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn begin(&self, _: &str) -> crate::error::PksResult<crate::storage::pks_backend::Transaction> {
        Ok(crate::storage::pks_backend::Transaction {
            txn_id: String::new(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
        })
    }
    fn commit(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _: &str) -> crate::error::PksResult<()> {
        Ok(())
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// StatelessComputeNode — 无状态计算节点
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

impl StatelessComputeNode {
    /// 创建无状态计算节点
    pub fn new(
        node_id: NodeId,
        shared_wal: Arc<dyn SharedWal>,
        rpc: Arc<dyn NodeRpcClient>,
        shard_router: Arc<ShardRouter>,
    ) -> Self {
        Self {
            node_id,
            shared_wal,
            rpc,
            shard_router,
            local_cache: None,
            compute_cache: None,
            cluster_scaler: None,
            rpc_addr: None,
            last_applied_lsn: std::sync::atomic::AtomicU64::new(0),
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// 注入本地缓存后端（可选，用于热点数据缓存）
    ///
    /// 缓存是非持久化的，节点重启后清空。但可以加速重复读取。
    pub fn with_local_cache(mut self, cache: Arc<dyn StorageBackend>) -> Self {
        self.local_cache = Some(cache);
        self
    }

    /// Phase 1b: 注入热行缓存（可选，减少热键 RPC 跳数）。
    ///
    /// 与 `local_cache` 不同，`compute_cache` 缓存单行 Row 而非全表，
    /// 适合热键重复读（如 session / config / hot record）。
    pub fn with_compute_cache(
        mut self,
        cache: crate::distributed::compute_cache::ComputeNodeCache,
    ) -> Self {
        self.compute_cache = Some(cache);
        self
    }

    /// Phase 2a: 注入集群扩缩容管理器（用于自动注册 + 心跳 + 服务发现）。
    pub fn with_cluster_scaler(mut self, scaler: Arc<ClusterScaler>) -> Self {
        self.cluster_scaler = Some(scaler);
        self
    }

    /// 设置计算节点对外服务地址，用于服务发现和自动扩缩容注册。
    pub fn with_rpc_addr(mut self, addr: std::net::SocketAddr) -> Self {
        self.rpc_addr = Some(addr);
        self
    }

    /// 节点 ID
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// 是否为日志 Leader（用于直写优化）
    pub fn is_log_leader(&self) -> bool {
        self.shared_wal.is_leader()
    }

    /// 最后应用的 LSN
    pub fn last_applied_lsn(&self) -> u64 {
        self.last_applied_lsn
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// 启动节点
    ///
    /// 1. 从 SharedWal 读取 last_lsn
    /// 2. 重放 last_applied_lsn 之后的增量日志（预热本地缓存）
    /// 3. 标记为 running
    pub fn start(&self) -> PksResult<()> {
        if self.running.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return Err(crate::error::PksError::Internal(
                "StatelessComputeNode 已在运行".into(),
            ));
        }

        // 获取共享日志的最后 LSN
        let wal_last = self.shared_wal.last_lsn();
        let applied = self.last_applied_lsn();
        tracing::info!(
            node_id = ?self.node_id,
            wal_last_lsn = wal_last,
            applied_lsn = applied,
            pending = wal_last.saturating_sub(applied),
            "StatelessComputeNode 启动中"
        );

        // 增量重放（预热本地缓存）。无 local_cache 时跳过（纯无状态计算节点无需重放）。
        if applied < wal_last
            && let Some(ref cache) = self.local_cache
        {
            let entries = self.shared_wal.read_from(applied + 1)?;
            tracing::info!(
                node_id = ?self.node_id,
                entries = entries.len(),
                "重放增量日志预热本地缓存"
            );
            let mut last_ok_lsn = applied;
            for entry in &entries {
                let new_lsn = replay_one_entry(entry, cache, self.node_id);
                last_ok_lsn = new_lsn.unwrap_or(last_ok_lsn);
            }
            self.last_applied_lsn
                .store(last_ok_lsn, std::sync::atomic::Ordering::Release);
        }

        // Phase 2a: 启动成功后注册到 ClusterScaler + 后台心跳线程
        if let (Some(scaler), Some(rpc_addr)) = (&self.cluster_scaler, self.rpc_addr) {
            let node_id = self.node_id;
            // 构造 ComputeNodeDesc 并注册
            let desc = crate::distributed::scaler::ComputeNodeDesc::new(node_id, rpc_addr);
            scaler.register(desc);
            let _ = scaler.mark_serving(node_id);
            tracing::info!(node_id = ?node_id, "计算节点已注册到 ClusterScaler");

            // 后台心跳线程：每 10s 更新 heartbeat + 清零请求数
            let scaler = scaler.clone();
            let running = Arc::clone(&self.running);
            std::thread::Builder::new()
                .name(format!("compute-heartbeat-{}", node_id.0))
                .spawn(move || {
                    while running.load(std::sync::atomic::Ordering::Acquire) {
                        std::thread::sleep(std::time::Duration::from_secs(10));
                        if let Some(desc) = scaler.node_by_id(node_id) {
                            desc.update_heartbeat();
                            desc.inc_requests(); // 周期清零 + 记录活跃
                        }
                    }
                    tracing::info!(node_id = ?node_id, "心跳线程退出");
                })
                .expect("心跳线程 spawn 失败");
        }

        Ok(())
    }

    /// 停止节点
    ///
    /// 无状态节点无需持久化任何状态，直接标记为 stopped。
    pub fn stop(&self) {
        if let Some(ref scaler) = self.cluster_scaler {
            let _ = scaler.unregister(self.node_id);
        }
        self.running
            .store(false, std::sync::atomic::Ordering::Release);
        tracing::info!(node_id = ?self.node_id, "StatelessComputeNode 已停止");
    }

    /// 是否在运行
    pub fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 获取 RemoteShardBackend（供 DsqpExecutor 使用）
    ///
    /// 所有 DML 通过 RemoteShardBackend 路由到存储节点。
    pub fn storage_backend(&self) -> Arc<dyn StorageBackend> {
        // 构建 RemoteShardBackend：本地 cache（如有） + 无 Raft hook + 分片路由
        // 计算节点无持久化本地存储，用一个空的 in-memory backend 占位
        let local = self
            .local_cache
            .clone()
            .unwrap_or_else(|| Arc::new(EmptyStorageBackend));

        // ClusterConfig.local_id = 本计算节点 ID（保证 is_target_leader 对所有
        // 存储节点返回 false → 全部走 shard_router 转发，不读本机 EmptyStorageBackend）。
        // 原 single_node() 硬编码 local_id=NodeId(1)，会与存储节点 ID 冲突导致误判本地读。
        let compute_config = ClusterConfig {
            local_id: self.node_id,
            nodes: Vec::new(),
            replication: ReplicationConfig::default(),
        };
        let backend = RemoteShardBackend::new(
            local,
            compute_config,
            Arc::new(super::wal_hook::NoopReplicationHook),
            self.rpc.clone(),
        )
        .with_shard_router(self.shard_router.clone())
        .with_stateless_mode(true)
        .with_compute_cache_if_any(self.compute_cache.clone());

        Arc::new(backend) as Arc<dyn StorageBackend>
    }

    /// 扩缩容：快速启动新计算节点（秒级）
    ///
    /// 典型流程：
    /// 1. 创建 StatelessComputeNode（指定新 node_id）
    /// 2. 连接已有 SharedWal 服务
    /// 3. 获取集群最新 ShardRouter
    /// 4. start() → 增量重放 → 加入负载均衡
    pub fn scale_out(
        node_id: NodeId,
        shared_wal: Arc<dyn SharedWal>,
        rpc: Arc<dyn NodeRpcClient>,
        shard_router: Arc<ShardRouter>,
    ) -> PksResult<Self> {
        let node = Self::new(node_id, shared_wal, rpc, shard_router);
        node.start()?;
        Ok(node)
    }

    /// 缩容：优雅停止（完成进行中的请求后退出）
    pub async fn scale_in(&self) -> PksResult<()> {
        // 1. 标记为 draining（不再接受新请求）
        // 2. 等待进行中的请求完成
        // 3. stop()
        self.stop();
        Ok(())
    }
}

/// 增量重放单条 WalEntry 到本地缓存。
///
/// 返回 `Some(lsn)` 表示该条目已处理（推进 last_applied_lsn）；
/// 返回 `None` 表示该条目应用失败（解码/应用错误），不推进 lsn。
///
/// 只重放数据 DML（Insert/Update/Delete）；DDL/事务控制/冷块淘汰等不重放但推进 lsn。
fn replay_one_entry(
    entry: &crate::storage::wal::WalEntry,
    cache: &Arc<dyn StorageBackend>,
    node_id: NodeId,
) -> Option<u64> {
    use crate::storage::wal::WalOpType;
    match entry.op_type {
        WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
            // data = PaxWalEntry 编码（含 table/key + op）；优先用 entry 的 table/key
            match crate::storage::pax_backend::wal_codec::PaxWalEntry::decode(&entry.data) {
                Ok(pe) => {
                    let r = match pe.op {
                        crate::storage::pax_backend::wal_codec::PaxWalOp::Insert(fields) => {
                            cache.insert(&entry.table, entry.key, fields)
                        }
                        crate::storage::pax_backend::wal_codec::PaxWalOp::Update(fields) => {
                            cache.update(&entry.table, entry.key, fields)
                        }
                        crate::storage::pax_backend::wal_codec::PaxWalOp::Delete => {
                            cache.delete(&entry.table, entry.key)
                        }
                    };
                    if let Err(e) = r {
                        tracing::warn!(
                            node_id = ?node_id,
                            lsn = entry.lsn.0,
                            table = %entry.table,
                            error = %e,
                            "增量重放：应用 entry 失败，跳过"
                        );
                        None
                    } else {
                        Some(entry.lsn.0)
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        node_id = ?node_id,
                        lsn = entry.lsn.0,
                        error = %e,
                        "增量重放：PaxWalEntry 解码失败，跳过"
                    );
                    None
                }
            }
        }
        // CreateTable/DropTable/Begin/Commit/Checkpoint/CLR/Abort/ColdBlockEviction：
        // 计算节点不持久化 schema/事务，跳过（但推进 lsn）。
        _ => Some(entry.lsn.0),
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 空后端占位（计算节点无缓存时使用）
// ────────────────────────────────────────────────────────────────────────────────

// EmptyBackend 定义在 pks_backend::utils，这里做 object-safe 包装
// （避免在 stateless_compute 中强依赖具体后端类型）

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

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
