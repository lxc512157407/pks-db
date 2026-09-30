//! 分布式运行时 — 顶层集成层
//!
//! 将所有分布式子系统编排到一个入口：
//! - ReplicationCoordinator（Raft 复制 + 状态机）
//! - ElectionManager（Leader 选举）
//! - FollowerReadDecider（Leader Lease 读）
//! - SnapshotManager（日志压缩）
//! - Background tasks（heartbeat + election tick + compaction）
//!
//! ## 架构
//!
//! ```text
//! ┌─────────────────────────────────────────────┐
//! │            DistributedRuntime               │
//! │  ┌──────────────┐  ┌─────────────────────┐  │
//! │  │ Coordinator  │  │  ElectionManager    │  │
//! │  │ (Raft 核心)  │  │  (Leader 选举)      │  │
//! │  └──────┬───────┘  └─────────┬─────────────┘  │
//! │         │                     │              │
//! │  ┌──────┴───────┐  ┌─────────┴────────────┐  │
//! │  │ FollowerRead │  │  SnapshotManager    │  │
//! │  │ (Lease 读)   │  │  (日志压缩)         │  │
//! │  └──────────────┘  └─────────────────────┘  │
//! └─────────────────────────────────────────────┘
//! ```
//!
//! 2026-09-05 plan46：原单文件 runtime.rs（2637 行）按职责拆为子模块目录。
//! 零语义搬运：struct/Drop 留本文件；impl 块按域分入子模块（子模块作为后代
//! 可访问本模块私有字段）；对外路径 `distributed::runtime::*` 经 re-export
//! 零漂移；本文件顶层命名空间镜像保留——tests 的 `use super::*` 依赖它。

/// 缓存失效弱依赖（Plan34 S4-批B 破环）：root 时代 `Arc<CacheInvalidator>`
/// （executor 域）改为 trait 注入——distributed 不能反向依赖 executor。
/// root 装配面经 `DistributedRuntimeBuilder::cache_invalidation(...)` 注入
/// executor 侧 CacheManager（其 impl 本 trait，root src/lib.rs 装配段）。
pub trait CacheInvalidator: Send + Sync {
    /// 失效指定命名空间键（`{instance_id}::{table}`）下的全部缓存条目。
    fn invalidate_table(&self, cache_key: &str);
}

use std::collections::HashMap;
use std::sync::Arc;

use super::election::ElectionManager;
use super::leader_lease::{FollowerReadDecider, ReadMode};
use super::leader_redirect::LeaderRedirectGuard;
use super::replication::ReplicationCoordinator;
use super::snapshot::SnapshotManager;
use super::transport::{AppendEntriesRequest, AppendEntriesResponse};
use super::types::{ClusterConfig, NodeId};
use super::wal_hook::WalReplicationHook;
use crate::error::PksResult;

pub use backup::{BackupManifest, BackupShardEntry};
pub use builder::DistributedRuntimeBuilder;

mod background;
mod backup;
mod builder;
mod migration;
mod setup;
mod shard_ops;

#[cfg(test)]
mod tests;

/// 分布式运行时
///
/// 构建方式：`DistributedRuntime::builder().build()`
pub struct DistributedRuntime {
    /// Raft 复制协调器（默认 shard_id=0，兼容单 group 场景）
    pub coordinator: Arc<ReplicationCoordinator>,
    /// Multi-Raft：per-shard 协调器（shard_id=0 复用 coordinator）
    ///
    /// C2: 多节点模式下按 ShardMap 为每个 shard 构造独立 coordinator，
    /// 每个 shard 有独立 Raft 日志（raft_log_{shard_id}.dat），互不阻塞。
    shard_coordinators:
        parking_lot::RwLock<HashMap<super::shard_router::ShardId, Arc<ReplicationCoordinator>>>,
    /// Leader 选举管理器
    pub election: Arc<ElectionManager>,
    /// Follower Lease 读决策器
    pub read_decider: Arc<FollowerReadDecider>,
    /// Leader 重定向守卫
    pub redirect_guard: Arc<LeaderRedirectGuard>,
    /// Snapshot 管理器
    pub snapshot: Arc<SnapshotManager>,
    /// 对账钩子（2026-09-05 审计 R3 接线；None = 单节点/纯内存/显式禁用）。
    /// 由 builder 预装配，引擎侧注册进 HookRegistry（after_batch 周期探测）。
    reconciliation_hook: Option<Arc<crate::reconciliation::ReconciliationHook>>,
    /// WAL 复制 Hook（P1-1：供 RemoteShardBackend 接入 Raft 复制）
    ///
    /// 单节点模式返回 `NoopReplicationHook`（零开销透传）；
    /// 多节点模式返回 `RaftReplicationHook`（按 per_table_ack 路由 AckLevel）。
    replication_hook: Arc<dyn WalReplicationHook>,
    /// 集群配置
    config: ClusterConfig,
    /// 分片路由器（Multi-Raft：split/rebalance 时更新 ShardMap）
    shard_router: Option<Arc<super::shard_router::ShardRouter>>,
    /// 节点 RPC 客户端（split/rebalance 时搬数据用；None = 单节点/未注入）
    rpc_client: Option<Arc<dyn super::remote_backend::NodeRpcClient>>,
    /// Raft 持久化目录（split 时为新 shard 建 log/state 文件用）
    raft_dir: Option<std::path::PathBuf>,
    /// P3：节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(feature = "crypto-gm")]
    node_auth_config: Option<Arc<crate::distributed::node_auth::NodeAuthConfig>>,
    /// D3：自动分片分裂开关（默认关，[cluster].auto_split = true 启用）
    auto_split_enabled: Arc<std::sync::atomic::AtomicBool>,
    /// D3：per-shard 写入计数（热度指标，后台线程据此决定是否 split）
    shard_write_counts: Arc<parking_lot::Mutex<HashMap<super::shard_router::ShardId, u64>>>,
    /// D3：自动分裂的写入阈值（默认 100_000）。原子化以支持运行时热调
    /// （plan26 3.3：后台线程与 trigger_split_if_hot 均读当前值）。
    auto_split_threshold: Arc<std::sync::atomic::AtomicU64>,
    /// D6：自动负载均衡调度器（None = 未注入）
    cluster_scaler: Option<Arc<super::scaler::ClusterScaler>>,
    /// D6：自动扩缩容开关（默认关）
    auto_scale_enabled: Arc<std::sync::atomic::AtomicBool>,
    /// D6：rebalance 触发回调（auto_scale 线程检测到不均衡时调用）。
    /// 由 build() 注入，封装 rebalance_shards 调用，避免线程持有 runtime Arc 循环。
    /// 回调包装层的类型即线程安全契约（Arc<Mutex<Option<Arc<dyn Fn>>>>）。
    #[allow(clippy::type_complexity)]
    rebalance_trigger: Arc<parking_lot::Mutex<Option<Arc<dyn Fn(i32) + Send + Sync>>>>,
    /// D3：自动分裂触发回调（auto_split 线程检测到热点时调用）。
    /// 与 rebalance_trigger 同构：用 Weak<Self> 打破 Arc 循环，运行时 upgrade。
    #[allow(clippy::type_complexity)]
    split_trigger: Arc<parking_lot::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    /// 后台线程停止标志（start_background_tasks 启动的所有线程共享）。
    /// Drop 时自动置 true，让 heartbeat/election/snapshot/auto-split 线程退出。
    stop_flag: super::background::StopFlag,
}

impl Drop for DistributedRuntime {
    fn drop(&mut self) {
        // 停止所有后台线程（heartbeat/election/snapshot/auto-split）。
        // 测试中 DistributedRuntime drop 时自动触发，防止永生线程泄漏。
        self.stop_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl DistributedRuntime {
    /// 创建构建器
    pub fn builder() -> DistributedRuntimeBuilder {
        DistributedRuntimeBuilder::default()
    }

    /// 获取 WAL 复制 Hook（P1-1）
    ///
    /// `RemoteShardBackend` 通过此 Hook 接入 Raft 复制：
    /// - DML 写入完成后调用 `hook.on_batch_flushed()` 触发复制
    /// - Hook 内部根据 per_table_ack 配置解析有效 AckLevel
    pub fn replication_hook(&self) -> Arc<dyn WalReplicationHook> {
        self.replication_hook.clone()
    }

    /// C2: 获取指定 shard 的 coordinator
    ///
    /// Multi-Raft：每个 shard 有独立的 coordinator 和 Raft 日志。
    /// shard_id=0 返回默认 coordinator（兼容单 group 场景）。
    /// 未注册的 shard 返回默认 coordinator（降级为单 group）。
    pub fn coordinator_for_shard(
        &self,
        shard_id: super::shard_router::ShardId,
    ) -> Arc<ReplicationCoordinator> {
        if shard_id.0 == 0 {
            return self.coordinator.clone();
        }
        let coordinators = self.shard_coordinators.read();
        coordinators
            .get(&shard_id)
            .cloned()
            .unwrap_or_else(|| self.coordinator.clone())
    }

    /// C2: 注册一个 per-shard coordinator
    ///
    /// 多节点启动时按 ShardMap 为每个 shard 构造独立 coordinator 后调用此方法注册。
    pub fn register_shard_coordinator(
        &self,
        shard_id: super::shard_router::ShardId,
        coordinator: Arc<ReplicationCoordinator>,
    ) {
        self.shard_coordinators
            .write()
            .insert(shard_id, coordinator);
    }

    /// C2: 获取所有已注册的 shard ID 列表
    pub fn shard_ids(&self) -> Vec<super::shard_router::ShardId> {
        let coordinators = self.shard_coordinators.read();
        coordinators.keys().copied().collect()
    }

    /// CR-2026-09-08-P3：分片路由器访问器（None = 单 group 部署）。
    /// engine builder 装配 per-shard Leader 路由接线时判断 Multi-Raft 模式用。
    pub fn shard_router(&self) -> Option<Arc<super::shard_router::ShardRouter>> {
        self.shard_router.clone()
    }

    /// CR-2026-09-08-#8 观测面 + 测试/运维入口：快照所有 per-shard coordinator。
    ///
    /// 用途：①运维诊断逐 shard 的复制状态（match_index/commit 差 = 落后量）；
    /// ②集成测试对 per-shard 选举做驱动（Multi-Raft 下每个 shard 组独立选主，
    /// 无背景选举线程时需显式 become_leader）。快照语义避免持锁跨调用。
    pub fn shard_coordinators_snapshot(
        &self,
    ) -> Vec<(super::shard_router::ShardId, Arc<ReplicationCoordinator>)> {
        self.shard_coordinators
            .read()
            .iter()
            .map(|(sid, c)| (*sid, Arc::clone(c)))
            .collect()
    }

    /// CR-2026-09-08-#8 观测面：全集群复制落后量快照（Leader 视角）。
    ///
    /// 返回 (shard_id, [(peer, match_index), ...], commit_index)——match_index
    /// 距 commit_index 的差即该 Follower 的日志落后量。单 group 场景 shard_id=0。
    pub fn replication_lag_snapshot(
        &self,
    ) -> Vec<(
        super::shard_router::ShardId,
        u64,
        Vec<(NodeId, u64)>,
    )> {
        let mut out = Vec::new();
        let default_stats = self.coordinator.stats();
        out.push((
            super::shard_router::ShardId::new(0),
            default_stats.commit_index,
            default_stats
                .match_index
                .iter()
                .map(|(id, idx)| (*id, *idx))
                .collect(),
        ));
        for (sid, coord) in self.shard_coordinators_snapshot() {
            let stats = coord.stats();
            out.push((
                sid,
                stats.commit_index,
                stats.match_index.iter().map(|(id, idx)| (*id, *idx)).collect(),
            ));
        }
        out
    }

    /// 处理 Leader 发来的 AppendEntries（含 heartbeat）
    ///
    /// 在 coordinator 原有逻辑之上，额外闭合 Leader Lease 续约回路。
    pub fn handle_append_entries(&self, request: AppendEntriesRequest) -> AppendEntriesResponse {
        let leader_id = request.leader_id;
        let term = request.term;
        let leader_hlc_ts = request.leader_hlc_ts;
        let is_heartbeat = request.entries.is_empty();

        // Multi-Raft：按 shard_id 路由到对应 coordinator（shard 0/未知 → 默认 coordinator）
        let coord = self.coordinator_for_shard(super::shard_router::ShardId(request.shard_id));
        let response = coord.handle_append_entries(request);

        // 闭合 1b-7：heartbeat 成功 → 续约 Leader Lease（仅 shard 0 影响 read_decider）
        if response.success && is_heartbeat && response.shard_id == 0 {
            self.read_decider.renew_lease(leader_id, term);
        }

        // 闭合 HLC 时钟同步：收到 Leader 的 HLC 时间戳 → observe 对齐
        // CR-2026-09-06-#1：HLC 是进程级物理时钟（HlcClock 全节点共享实例），
        // 原实现限定 shard 0 才 observe——Multi-Raft 下若 shard 0 的 Leader
        // 恰为本节点（只发不收），其它 shard 的 Follower 心跳携带的 HLC 戳
        // 被丢弃 → 时钟漂移收敛慢。observe 幂等且取 max（HLC 语义），任何
        // shard 的合法 Leader 戳都参与对齐是安全的（term 校验已在
        // handle_append_entries 内完成，这里 response.success 已含）。
        if response.success && leader_hlc_ts > 0 {
            let remote_ts = super::hlc::HlcTimestamp::decode(leader_hlc_ts);
            self.coordinator.hlc().observe(remote_ts);
        }

        response
    }

    /// 判断当前读模式
    pub fn read_mode(&self) -> ReadMode {
        self.read_decider.decide_read_mode()
    }

    /// 是否为 Leader
    pub fn is_leader(&self) -> bool {
        self.coordinator.is_leader()
    }

    /// D3：记录一次 shard 写入（热度指标）。DML 路径可调用，供自动 split 判定。
    pub fn record_shard_write(&self, shard_id: super::shard_router::ShardId) {
        let mut counts = self.shard_write_counts.lock();
        *counts.entry(shard_id).or_insert(0) += 1;
    }

    /// D3：设置自动分裂开关（运行时动态启停）。
    pub fn set_auto_split(&self, enabled: bool) {
        self.auto_split_enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    /// D3：设置自动分裂写入阈值（运行时热调，plan26 3.3）。
    /// 原子存储，后台线程与 trigger_split_if_hot 均读当前值。
    pub fn set_auto_split_threshold(&self, threshold: u64) {
        self.auto_split_threshold
            .store(threshold.max(1), std::sync::atomic::Ordering::SeqCst);
    }

    /// D3：查询各 shard 累计写入热度（监控/测试用）。
    pub fn shard_write_counts(&self) -> HashMap<super::shard_router::ShardId, u64> {
        self.shard_write_counts.lock().clone()
    }

    /// D3：检查热点并触发分裂（手动/外部调度器调用，接通 HotRegionManager→split_shards）。
    ///
    /// 遍历 `shard_write_counts`，对任一写入次数 ≥ 阈值的 shard 调 `split_shards`。
    /// 需 shard_router + rpc_client 已注入（否则返回 Err 提示接线缺失）。
    pub fn trigger_split_if_hot(&self) -> PksResult<()> {
        let snapshot = self.shard_write_counts.lock().clone();
        let threshold = self
            .auto_split_threshold
            .load(std::sync::atomic::Ordering::SeqCst);
        let hot: Vec<_> = snapshot
            .into_iter()
            .filter(|(_, c)| *c >= threshold)
            .collect();
        if hot.is_empty() {
            return Ok(());
        }
        tracing::info!(?hot, threshold = threshold, "auto split triggered");
        // split_shards 对全集群生效（shard_count 翻倍），传空表 = 作用于全部表。
        let _report = self.split_shards(&[])?;
        Ok(())
    }

    /// D6：设置自动扩缩容开关（运行时动态启停）。
    pub fn set_auto_scale(&self, enabled: bool) {
        self.auto_scale_enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    /// D9：CDC 跨节点事件流接线——为 CDC 管理器注册集群所有 peer 节点的远程观察者。
    ///
    /// 从 `ClusterConfig.nodes` 取出除本节点外的所有 peer id，
    /// 调 `DistributedCdcManager::register_peer_observers`。
    /// 调用方在 build 后（已持有 cdc_manager）显式调用此方法接线。
    pub fn wire_cdc_peer_observers(&self, cdc_manager: &super::cdc::DistributedCdcManager) {
        let peers: Vec<NodeId> = self
            .config
            .nodes
            .iter()
            .filter(|n| n.id != self.config.local_id)
            .map(|n| n.id)
            .collect();
        cdc_manager.register_peer_observers(&peers);
    }

    /// 对账钩子访问器（2026-09-05 审计 R3 接线；None = 未装配）
    pub fn reconciliation_hook(
        &self,
    ) -> Option<Arc<crate::reconciliation::ReconciliationHook>> {
        self.reconciliation_hook.clone()
    }

    /// 获取集群配置引用
    pub fn config(&self) -> &ClusterConfig {
        &self.config
    }
}
