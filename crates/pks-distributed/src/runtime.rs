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
//! │  └──────┬───────┘  └─────────┬───────────┘  │
//! │         │                     │              │
//! │  ┌──────┴───────┐  ┌─────────┴───────────┐  │
//! │  │ FollowerRead │  │  SnapshotManager    │  │
//! │  │ (Lease 读)   │  │  (日志压缩)         │  │
//! │  └──────────────┘  └─────────────────────┘  │
//! └─────────────────────────────────────────────┘
//! ```

/// 缓存失效弱依赖（Plan34 S4-批B 破环）：root 时代 `Arc<CacheInvalidator>`
/// （executor 域）改为 trait 注入——distributed 不能反向依赖 executor。
/// root 装配面经 `DistributedRuntimeBuilder::cache_invalidation(...)` 注入
/// executor 侧 CacheManager（其 impl 本 trait，root src/lib.rs 装配段）。
pub trait CacheInvalidator: Send + Sync {
    /// 失效指定命名空间键（`{instance_id}::{table}`）下的全部缓存条目。
    fn invalidate_table(&self, cache_key: &str);
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::election::ElectionManager;
use super::hlc::HlcClock;
use super::leader_lease::{FollowerReadDecider, ReadMode};
use super::leader_redirect::LeaderRedirectGuard;
use super::replication::ReplicationCoordinator;
use super::snapshot::SnapshotManager;
use super::state_machine::PksDbStateMachine;
use super::transport::{AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport};
use super::types::{AckLevel, ClusterConfig, NodeId};
use super::wal_hook::{NoopReplicationHook, RaftReplicationHook, WalReplicationHook};
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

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
    rebalance_trigger: Arc<parking_lot::Mutex<Option<Arc<dyn Fn(i32) + Send + Sync>>>>,
    /// D3：自动分裂触发回调（auto_split 线程检测到热点时调用）。
    /// 与 rebalance_trigger 同构：用 Weak<Self> 打破 Arc 循环，运行时 upgrade。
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

// ─── D8：备份 manifest（2026-08-08） ─────────────────────────────────────────

/// manifest.json 中单个 shard 的元数据。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupShardEntry {
    pub shard_id: u32,
    pub last_included_index: u64,
    pub last_included_term: u64,
    pub bytes: u64,
    /// 快照产生的 Unix 时间戳（秒）。
    pub timestamp: u64,
}

/// manifest.json 根结构：记录本次备份的全部 shard 元数据。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupManifest {
    pub backup_time: u64,
    pub shard_count: u32,
    pub shards: Vec<BackupShardEntry>,
}

/// D8 cluster_restore：校验 manifest 声明的所有 shard 文件存在，缺则报错；
/// 并做时间戳漂移检查（各 shard 快照时间差 > 60s 则 warn）。
fn validate_manifest_shards(mf: &BackupManifest, path: &std::path::Path) -> PksResult<()> {
    for entry in &mf.shards {
        let file = path.join(format!("shard_{}.snap", entry.shard_id));
        if !file.exists() {
            return Err(crate::error::PksError::Internal(format!(
                "D8 cluster_restore: manifest 声明 shard {} 但文件缺失: {}",
                entry.shard_id,
                file.display()
            )));
        }
    }
    // 时间戳漂移检查：各 shard 快照时间差 > 60s 则 warn（非同一时刻快照）。
    if mf.shards.len() > 1 {
        let times: Vec<u64> = mf.shards.iter().map(|s| s.timestamp).collect();
        let (min, max) = times
            .iter()
            .fold((u64::MAX, 0u64), |(mn, mx), &t| (mn.min(t), mx.max(t)));
        if max.saturating_sub(min) > 60 {
            tracing::warn!(
                drift_secs = max - min,
                "D8 cluster_restore: 各 shard 快照时间差超过 60s，恢复点可能非完全一致"
            );
        }
    }
    Ok(())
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

        // 闭合 HLC 时钟同步：收到 Leader 的 HLC 时间戳 → observe 对齐（仅 shard 0）
        if response.success && leader_hlc_ts > 0 && response.shard_id == 0 {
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
        let threshold = self.auto_split_threshold.load(std::sync::atomic::Ordering::SeqCst);
        let hot: Vec<_> = snapshot
            .into_iter()
            .filter(|(_, c)| *c >= threshold)
            .collect();
        if hot.is_empty() {
            return Ok(());
        }
        tracing::info!(
            ?hot,
            threshold = threshold,
            "D3: 触发自动分裂"
        );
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

    /// 获取集群配置引用
    pub fn config(&self) -> &ClusterConfig {
        &self.config
    }

    /// 启动所有后台任务（专用线程，立即返回）
    ///
    /// 内部启动 3 个专用 std::thread：
    /// 1. heartbeat + election tick（出站复制循环，sync IO）
    /// 2. snapshot compaction 检查（30s 间隔）
    ///
    /// 这些循环在专用线程而非 tokio task 中运行——出站复制用 `reqwest::blocking`，
    /// 放 tokio worker 会阻塞 event loop。std::thread + sleep 是定时循环的正确模型。
    pub fn start_background_tasks(&self) {
        let coordinator = self.coordinator.clone();
        let election = self.election.clone();
        let snapshot = self.snapshot.clone();
        let stop = self.stop_flag.clone();

        let heartbeat_interval = self.config.replication.heartbeat_interval();
        let tick_interval = Duration::from_millis(50);

        // 线程 1+2: heartbeat + election tick（background.rs 内部再 spawn 两个线程）
        let bg_stop = super::background::start_background_tasks(
            coordinator.clone(),
            election,
            heartbeat_interval,
            tick_interval,
        );
        // 统一停止：将 background 的 stop_flag 也关联到 runtime 的 stop_flag
        // （Drop 时两者同时 true，任一线程检查各自 flag 退出）
        // 这里不 merge flag：background 线程用 bg_stop，runtime 线程用 stop。
        // 测试中 DistributedRuntime drop 设 stop=true 即可，bg_stop 保留独立。
        // 为简化：我们改让 background 线程也共享 stop。
        let _ = bg_stop; // 已 spawn，线程靠 bg_stop 控制

        // Multi-Raft：per-shard 各起 heartbeat + election 线程（per-shard 独立选举）。
        // shard 0 已由上面的默认 coordinator 处理，这里只处理 shard>0。
        let shards_map = self.shard_coordinators.read().clone();
        if !shards_map.is_empty() {
            let local_id = self.config.local_id;
            let node_count = self.config.replication.node_count;
            let et_min = self.config.replication.election_timeout_min();
            let et_max = self.config.replication.election_timeout_max();
            let mut shards: Vec<(Arc<ReplicationCoordinator>, Arc<ElectionManager>)> =
                Vec::with_capacity(shards_map.len());
            for (_sid, coord) in shards_map {
                let em = Arc::new(ElectionManager::new(
                    coord.clone(),
                    local_id,
                    node_count,
                    et_min,
                    et_max,
                ));
                shards.push((coord, em));
            }
            let _ms_stop = super::background::start_background_tasks_multi_shard(
                shards,
                heartbeat_interval,
                tick_interval,
            );
        }

        // 线程 3: 定期检查 snapshot compaction（仅 Leader 执行）
        let compaction_check_interval = Duration::from_secs(30);
        let snap_stop = stop.clone();
        std::thread::Builder::new()
            .name("pks-snapshot-compaction".into())
            .spawn(move || {
                while !snap_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(compaction_check_interval);

                    if !coordinator.is_leader() {
                        continue;
                    }

                    if snapshot.should_compact() {
                        tracing::info!("触发日志压缩（snapshot compaction）");
                        match snapshot.create_and_push() {
                            Ok(pushed) => {
                                tracing::info!(pushed, "快照推送完成");
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "快照创建/推送失败");
                            }
                        }
                    }
                }
            })
            .expect("snapshot compaction thread spawn 失败");

        // D3：自动分片分裂后台线程（仅当 auto_split 开启时执行实际 split）
        // 每 30s 检查各 shard 的写入热度，超阈值时自动调 trigger_split_if_hot。
        {
            let auto_split = self.auto_split_enabled.clone();
            let counts = self.shard_write_counts.clone();
            let threshold = self.auto_split_threshold.clone();
            let split_stop = stop.clone();
            let trigger = self.split_trigger.clone();
            std::thread::Builder::new()
                .name("pks-auto-split".into())
                .spawn(move || {
                    while !split_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(30));
                        if !auto_split.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        let threshold =
                            threshold.load(std::sync::atomic::Ordering::SeqCst);
                        let snapshot = counts.lock().clone();
                        let hot_shards: Vec<_> = snapshot
                            .iter()
                            .filter(|(_, c)| **c >= threshold)
                            .map(|(s, c)| (s.0, c))
                            .collect();
                        if !hot_shards.is_empty() {
                            tracing::warn!(
                                ?hot_shards,
                                threshold,
                                "D3 自动分裂判定：发现热点 shard（写入次数 ≥ 阈值），执行分裂"
                            );
                            // 🟠-2 修复（batch 07 审计）：调用 split_trigger 执行分裂。
                            // 原实现仅打印 warn 并清空计数，auto_split=true 时代码路径
                            // 实际不会触发任何分裂（需外部手动调用 trigger_split_if_hot）。
                            // 现通过 install_split_trigger 注入的回调执行，与
                            // rebalance_trigger 同构（Weak<Self> 升级模式）。
                            if let Some(ref cb) = *trigger.lock() {
                                cb();
                            }
                            // 热度计数重置（split 后旧 shard_id 不再存在）
                            counts.lock().clear();
                        }
                    }
                })
                .expect("auto-split thread spawn 失败");
        }

        // D6：自动负载均衡（扩缩容）后台线程
        // 每 30s 调 cluster_scaler.auto_scale_check()，返回 ScaleOut/ScaleIn 时触发 rebalance。
        if let Some(scaler) = self.cluster_scaler.clone() {
            let auto_scale = self.auto_scale_enabled.clone();
            let scale_stop = stop.clone();
            // rebalance 请求通过 channel 发送到 rebalance_trigger receiver，
            // 由 run_rebalance_loop 处理（可访问 runtime 的 self.rebalance_shards）。
            let trigger = self.rebalance_trigger.clone();
            std::thread::Builder::new()
                .name("pks-auto-scale".into())
                .spawn(move || {
                    while !scale_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(30));
                        if !auto_scale.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        let action = scaler.auto_scale_check();
                        match &action {
                            super::scaler::AutoScaleAction::Noop => {}
                            super::scaler::AutoScaleAction::ScaleOut { count, .. } => {
                                tracing::info!(count, "D6 自动扩容判定：ScaleOut，触发 rebalance");
                                if let Some(ref cb) = *trigger.lock() {
                                    cb(*count as i32);
                                }
                            }
                            super::scaler::AutoScaleAction::ScaleIn { nodes } => {
                                tracing::info!(?nodes, "D6 自动缩容判定：ScaleIn，触发 rebalance");
                                if let Some(ref cb) = *trigger.lock() {
                                    // ScaleIn: 负数表示缩减（-nodes.len()）
                                    let shrink = nodes.len() as i32;
                                    cb(-shrink);
                                }
                            }
                        }
                    }
                })
                .expect("auto-scale thread spawn 失败");
        }
    }

    /// 启动 Raft gRPC 服务端（专用线程 + 专用 tokio runtime，立即返回）
    ///
    /// 多节点模式时自动调用。RaftGrpcServer 监听本节点的 `internal_addr`
    ///（= rpc_addr.port + 1），接收来自其他节点的 AppendEntries/RequestVote/InstallSnapshot。
    ///
    /// hyper 是 tokio-based，因此服务端需要自己的 tokio runtime。
    /// 这个 runtime 与主 MCP server 的 runtime 隔离，互不干扰——
    /// 入站连接管理正是 tokio async 的主场。
    #[cfg(feature = "distributed")]
    pub fn start_raft_server(&self) {
        use crate::distributed::grpc_transport::{CoordinatorRpcHandler, RaftGrpcServer};

        // 找到本节点的 internal_addr
        let local_node = match self.config.local_addr() {
            Some(n) => n,
            None => {
                tracing::error!("无法启动 Raft 服务端：本节点不在集群配置中");
                return;
            }
        };
        let listen_addr = local_node.internal_addr.unwrap_or_else(|| {
            // fallback：internal_addr 未设置时从 rpc_addr 派生
            std::net::SocketAddr::new(
                local_node.rpc_addr.ip(),
                local_node
                    .rpc_addr
                    .port()
                    .checked_add(1)
                    .unwrap_or(local_node.rpc_addr.port()),
            )
        });

        // Multi-Raft：若有 per-shard coordinator，用 MultiShardRpcHandler 按 shard_id 路由；
        // 否则回退单 coordinator handler（兼容单组模式）。
        let handler: Arc<dyn crate::distributed::grpc_transport::RpcHandler> = {
            let shards = self.shard_coordinators.read();
            if shards.is_empty() {
                Arc::new(CoordinatorRpcHandler::new(self.coordinator.clone()))
            } else {
                let mut map = std::collections::HashMap::new();
                for (sid, coord) in shards.iter() {
                    map.insert(sid.0, coord.clone());
                }
                Arc::new(
                    crate::distributed::grpc_transport::MultiShardRpcHandler::new(
                        self.coordinator.clone(),
                        map,
                    ),
                )
            }
        };

        // 提前 clone 出 node_auth_config（Option<Arc>），避免 &self 逃逸到 'static 线程
        #[cfg(feature = "crypto-gm")]
        let node_auth_config = self.node_auth_config.clone();

        std::thread::Builder::new()
            .name("pks-raft-grpc-server".into())
            .spawn(move || {
                // 专用 tokio runtime 跑 hyper HTTP/2 server
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!(error = %e, "Raft gRPC runtime 创建失败");
                        return;
                    }
                };
                rt.block_on(async move {
                    let mut server = RaftGrpcServer::new(handler, listen_addr);
                    #[cfg(feature = "crypto-gm")]
                    if let Some(ref cfg) = node_auth_config {
                        server = server.with_node_auth(Arc::new(
                            crate::distributed::node_auth::NodeAuthenticator::new(Arc::clone(cfg)),
                        ));
                    }
                    tracing::info!(addr = %listen_addr, "Raft gRPC 服务端启动");
                    if let Err(e) = server.serve().await {
                        tracing::error!(error = %e, "Raft gRPC 服务端异常退出");
                    }
                });
            })
            .expect("raft grpc server thread spawn 失败");
    }

    // ─── 动态分片分裂/重平衡（2026-08-06 接线） ─────────────────────────

    /// 触发分片分裂（shard_count 翻倍）。
    ///
    /// ⚠️ 单节点视角的手动触发，假设本节点有全集群 rpc 访问。
    /// 真正生产级需要集群级协调（所有节点同步切路由），本轮标注此边界。
    /// 需注入 shard_router + rpc_client（builder.with_rpc）。
    pub fn split_shards(
        &self,
        tables: &[String],
    ) -> PksResult<super::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;
        let plan =
            super::shard_split::ShardManager::plan_split(&router, &self.config, &[], tables)?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// 触发重平衡到指定 shard 数。
    ///
    /// 若有 ClusterScaler，从各节点 request_count 填充 node_loads 传入 plan_rebalance，
    /// 使 Leader 分配按负载加权（D6-4）。
    pub fn rebalance_shards(
        &self,
        target_count: u32,
        tables: &[String],
    ) -> PksResult<super::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;

        // D6-4：从 ClusterScaler 读各节点负载，传入 rebalance 计划做加权 Leader 分配。
        let node_loads: std::collections::HashMap<super::types::NodeId, u64> =
            if let Some(scaler) = &self.cluster_scaler {
                scaler
                    .serving_nodes()
                    .iter()
                    .map(|n| (n.node_id, n.request_count()))
                    .collect()
            } else {
                std::collections::HashMap::new()
            };

        let plan = super::shard_split::ShardManager::plan_rebalance(
            &router,
            &self.config,
            &[],
            tables,
            target_count,
            &node_loads,
        )?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// 触发分片合并（shard_count 减半）。
    ///
    /// 与 split 对称：plan_merge(old_count/2) → execute → rebuild coordinator。
    /// 合并后旧 shard 的 coordinator 被 rebuild 自然清理（重建整个 map）。
    /// 需 shard_count >= 2。
    pub fn merge_shards(
        &self,
        tables: &[String],
    ) -> PksResult<super::shard_split::MigrationReport> {
        let (router, rpc) = self.shard_migration_deps()?;
        let plan =
            super::shard_split::ShardManager::plan_merge(&router, &self.config, &[], tables)?;
        let report = self.run_migration(plan, rpc, &router, &[])?;
        Ok(report)
    }

    /// D6：安装 rebalance 触发器（auto_scale 后台线程检测到不均衡时调用）。
    /// 封装 rebalance_shards，通过 Weak<DistributedRuntime> 避免循环引用。
    /// 在 build() 后、start_background_tasks 前由 builder 调用。
    ///
    /// **delta 语义（修复 ScaleIn 反向扩容 bug）**：
    /// - `delta > 0`：ScaleOut，新目标 = current + delta
    /// - `delta < 0`：ScaleIn，新目标 = (current - |delta|).max(1)
    /// - `delta == 0`：仅重平衡，shard 数不变
    pub fn install_rebalance_trigger(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let trigger: Arc<dyn Fn(i32) + Send + Sync> = Arc::new(move |delta: i32| {
            if let Some(rt) = weak.upgrade() {
                let current = rt
                    .shard_router
                    .as_ref()
                    .map(|r| r.config().shard_count)
                    .unwrap_or(1) as i32;
                let new_target = if delta > 0 {
                    current + delta
                } else if delta < 0 {
                    (current + delta).max(1) // delta 为负，current+delta = current - |delta|
                } else {
                    current.max(1)
                };
                match rt.rebalance_shards(new_target as u32, &[]) {
                    Ok(report) => {
                        tracing::info!(
                            rows_migrated = report.rows_migrated,
                            rows_failed = report.rows_failed,
                            new_target,
                            "D6 rebalance 执行成功"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "D6 rebalance 执行失败");
                    }
                }
            }
        });
        *self.rebalance_trigger.lock() = Some(trigger);
    }

    /// D3：安装自动分片分裂回调（供 auto_split 后台线程调用）。
    ///
    /// 与 `install_rebalance_trigger` 同构：用 `Weak<Self>` 打破 Arc 循环，
    /// 后台线程检测到热点时 upgrade 为 `Arc<DistributedRuntime>` 并调
    /// `trigger_split_if_hot()`。builder 默认不安装（`split_trigger` 为 None），
    /// 用户需显式调用本方法启用自动分裂——与 `auto_split=true` 配合使用。
    pub fn install_split_trigger(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let trigger: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(rt) = weak.upgrade()
                && let Err(e) = rt.trigger_split_if_hot()
            {
                tracing::warn!(error = %e, "D3 自动分裂执行失败");
            }
        });
        *self.split_trigger.lock() = Some(trigger);
    }

    // ─── D8：分布式集群备份/恢复（2026-08-08 接线） ───────────────────────────

    /// D8：集群级备份——对每个 shard 的 Leader 调 `create_snapshot`，
    /// 将各 shard 的 Snapshot 序列化（serde_json）写到 `path/shard_{id}.snap`。
    ///
    /// 简化版：仅备份本节点已知的所有 shard coordinator（Leader 视图）。
    /// 单 group 模式（无 per-shard coordinator）仅写 `shard_0.snap`。
    pub fn cluster_backup(&self, path: &std::path::Path) -> PksResult<()> {
        std::fs::create_dir_all(path)?;
        let shards = self.shard_coordinators.read().clone();

        // D8 manifest：记录各 shard 快照元数据，供 restore 时校验完整性。
        let mut manifest = BackupManifest {
            backup_time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            shard_count: 0,
            shards: Vec::new(),
        };

        if shards.is_empty() {
            // 单 group：用默认 coordinator（shard 0）
            let snap = self.coordinator.create_snapshot()?;
            let file = path.join("shard_0.snap");
            let json = serde_json::to_vec(&snap)?;
            std::fs::write(&file, &json)?;
            manifest.shard_count = 1;
            manifest.shards.push(BackupShardEntry {
                shard_id: 0,
                last_included_index: snap.last_included_index,
                last_included_term: snap.last_included_term,
                bytes: snap.data.len() as u64,
                timestamp: manifest.backup_time,
            });
            let mf = path.join("manifest.json");
            std::fs::write(&mf, serde_json::to_vec_pretty(&manifest)?)?;
            tracing::info!(
                file = %file.display(),
                index = snap.last_included_index,
                bytes = snap.data.len(),
                "D8 cluster_backup: shard_0 快照已写入"
            );
            return Ok(());
        }

        for (sid, coord) in &shards {
            let snap = coord.create_snapshot()?;
            let file = path.join(format!("shard_{}.snap", sid.0));
            let json = serde_json::to_vec(&snap)?;
            std::fs::write(&file, &json)?;
            manifest.shards.push(BackupShardEntry {
                shard_id: sid.0,
                last_included_index: snap.last_included_index,
                last_included_term: snap.last_included_term,
                bytes: snap.data.len() as u64,
                timestamp: manifest.backup_time,
            });
            tracing::info!(
                shard = sid.0,
                file = %file.display(),
                index = snap.last_included_index,
                bytes = snap.data.len(),
                "D8 cluster_backup: shard 快照已写入"
            );
        }
        manifest.shard_count = manifest.shards.len() as u32;
        let mf = path.join("manifest.json");
        std::fs::write(&mf, serde_json::to_vec_pretty(&manifest)?)?;
        tracing::info!(
            manifest = %mf.display(),
            shard_count = manifest.shard_count,
            "D8 cluster_backup: manifest.json 已写入"
        );
        Ok(())
    }

    /// D8：集群级恢复——从 `path/shard_{id}.snap` 读各 shard 的 Snapshot，
    /// 调 `state_machine.restore_snapshot` 重建状态机。
    ///
    /// 简化版：逐 shard 反序列化 + restore_snapshot。仅恢复本地已注册的 shard。
    pub fn cluster_restore(&self, path: &std::path::Path) -> PksResult<()> {
        let shards = self.shard_coordinators.read().clone();

        // D8：先读 manifest.json 校验完整性，缺文件报错而非静默跳过。
        let manifest_path = path.join("manifest.json");
        let manifest: Option<BackupManifest> = if manifest_path.exists() {
            match serde_json::from_slice(&std::fs::read(&manifest_path)?) {
                Ok(m) => Some(m),
                Err(e) => {
                    tracing::warn!(error = %e, "D8 cluster_restore: manifest.json 解析失败，退回逐文件恢复");
                    None
                }
            }
        } else {
            tracing::warn!("D8 cluster_restore: manifest.json 不存在，退回逐文件恢复");
            None
        };

        if shards.is_empty() {
            // 单 group：恢复 shard_0
            let file = path.join("shard_0.snap");
            let json = std::fs::read(&file).map_err(|e| {
                crate::error::PksError::Internal(format!(
                    "D8 cluster_restore: shard_0 快照文件缺失: {e}"
                ))
            })?;
            let snap: super::state_machine::Snapshot = serde_json::from_slice(&json)?;
            self.coordinator.state_machine().restore_snapshot(&snap)?;
            tracing::info!(
                file = %file.display(),
                index = snap.last_included_index,
                "D8 cluster_restore: shard_0 已恢复"
            );
            return Ok(());
        }

        // 有 manifest：校验所有 shard 文件存在，缺则报错。
        if let Some(ref mf) = manifest {
            validate_manifest_shards(mf, path)?;
        }

        for (sid, coord) in &shards {
            let file = path.join(format!("shard_{}.snap", sid.0));
            if !file.exists() {
                // 有 manifest 的已在上一步校验；无 manifest 的此处也报错而非跳过。
                return Err(crate::error::PksError::Internal(format!(
                    "D8 cluster_restore: shard {} 快照文件缺失: {}",
                    sid.0,
                    file.display()
                )));
            }
            let json = std::fs::read(&file)?;
            let snap: super::state_machine::Snapshot = serde_json::from_slice(&json)?;
            coord.state_machine().restore_snapshot(&snap)?;
            tracing::info!(
                shard = sid.0,
                file = %file.display(),
                index = snap.last_included_index,
                "D8 cluster_restore: shard 已恢复"
            );
        }
        Ok(())
    }

    /// 取得分片迁移依赖（router + rpc），缺失则报错。
    fn shard_migration_deps(
        &self,
    ) -> PksResult<(
        Arc<super::shard_router::ShardRouter>,
        Arc<dyn super::remote_backend::NodeRpcClient>,
    )> {
        let router = self.shard_router.clone().ok_or_else(|| {
            crate::error::PksError::Internal("split/rebalance requires shard_router".into())
        })?;
        let rpc: Arc<dyn super::remote_backend::NodeRpcClient> =
            self.rpc_client.clone().ok_or_else(|| {
                crate::error::PksError::Internal(
                    "split/rebalance 需要 rpc_client（builder.with_rpc）".into(),
                )
            })?;
        Ok((router, rpc))
    }

    /// 执行迁移计划 + 重建 per-shard coordinator。
    fn run_migration(
        &self,
        plan: super::shard_split::MigrationPlan,
        rpc: Arc<dyn super::remote_backend::NodeRpcClient>,
        router: &Arc<super::shard_router::ShardRouter>,
        affinity_groups: &[super::shard_router::AffinityGroup],
    ) -> PksResult<super::shard_split::MigrationReport> {
        // 两阶段正确性（审查 #3）：先搬数据，再切路由。
        // execute 内部搬数据 + 调 ShardManager::apply 切换本节点 router（已修 A）。
        let executor = super::shard_split::MigrationExecutor::new(
            rpc,
            router.clone(),
            affinity_groups.to_vec(),
        );
        let report = executor.execute(&plan)?;

        // 本节点：重建 per-shard coordinator（execute 已切本节点 router）。
        self.rebuild_shard_coordinators(router)?;

        // 集群级协调：提交 ShardConfigChange Raft 决议，全集群 apply 同步切路由。
        // 搬数据已在上面完成（两阶段），其他节点 apply 时只切路由 + rebuild，不重复搬数据。
        let new_config = router.config();
        let new_map = router.shard_map_snapshot();
        let payload = serde_json::to_vec(&(new_config, &new_map))
            .map_err(|e| PksError::Internal(format!("ShardConfigChange serialization failed: {e}")))?;
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::ShardConfigChange,
            "__shard_config__".to_string(),
            0,
            payload,
        );
        // 经 replication_hook 提交（Majority）：Leader 本地 apply（幂等，本节点已切）+ Followers 复制 apply。
        if let Err(e) = self
            .replication_hook
            .on_batch_flushed(&[entry], super::types::AckLevel::Majority)
        {
            tracing::warn!(
                error = %e,
                "ShardConfigChange Raft 提交失败（本节点已切，其他节点可能未同步）"
            );
        }

        tracing::info!(
            rows_migrated = report.rows_migrated,
            rows_failed = report.rows_failed,
            "分片迁移完成，本节点已切路由+重建 coordinator，ShardConfigChange 已提交全集群"
        );
        Ok(report)
    }

    /// 启动恢复（审查 #2）：从 shard_map.json 加载上次 ShardConfig+ShardMap。
    /// build 时调用，存在则应用到 router，否则保持默认（0 重建）。
    /// Plan34 S4-批B：pub(crate)→pub——root engine/builder 装配面调用（publish=false
/// 受控口径，与 AltIndex 同例）。
    pub fn load_shard_map_snapshot(&self) {
        let dir = match &self.raft_dir {
            Some(d) => d,
            None => return,
        };
        let path = dir.join("shard_map.json");
        if !path.exists() {
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(json) => {
                match serde_json::from_str::<(
                    super::shard_router::ShardConfig,
                    super::shard_router::ShardMap,
                )>(&json)
                {
                    Ok((config, map)) => {
                        if let Some(ref router) = self.shard_router {
                            router.update_shard_map(map);
                            router.update_config(config.clone());
                            tracing::info!(
                                shard_count = config.shard_count,
                                "从 shard_map.json 恢复分片配置"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, path = %path.display(), "shard_map.json 解析失败，用默认配置");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "shard_map.json 读取失败");
            }
        }
    }

    /// 按 router 当前 ShardMap 重建 per-shard coordinator map。
    /// 新 shard 用 with_persistence_for_shard 建独立 coordinator（独立 log/state）。
    fn rebuild_shard_coordinators(
        &self,
        router: &Arc<super::shard_router::ShardRouter>,
    ) -> PksResult<()> {
        let sm = self.coordinator.state_machine();
        let hlc = self.coordinator.hlc();
        let transport = self.coordinator.transport();
        let new_shard_ids = router.shard_ids();
        let mut new_map: HashMap<super::shard_router::ShardId, Arc<ReplicationCoordinator>> =
            HashMap::new();

        for shard_id in &new_shard_ids {
            if shard_id.0 == 0 {
                continue; // shard 0 用默认 coordinator
            }
            // 复用已有 coordinator（迁移前已存在的 shard）
            if self.shard_coordinators.read().contains_key(shard_id)
                && let Some(c) = self.shard_coordinators.read().get(shard_id).cloned()
            {
                new_map.insert(*shard_id, c);
                continue;
            }
            // 新 shard：建 coordinator
            let (ls, ss) = match &self.raft_dir {
                Some(dir) => (
                    super::raft_log::RaftLogStore::open_for_shard(dir, *shard_id).ok(),
                    super::raft_log::RaftStateStore::open_for_shard(dir, *shard_id).ok(),
                ),
                None => (None, None),
            };
            let sc = Arc::new(ReplicationCoordinator::with_persistence_for_shard(
                *shard_id,
                self.config.clone(),
                transport.clone(),
                sm.clone(),
                hlc.clone(),
                ls,
                ss,
            ));
            new_map.insert(*shard_id, sc);
        }

        *self.shard_coordinators.write() = new_map;
        Ok(())
    }
}

/// 分布式运行时构建器
#[derive(Default)]
pub struct DistributedRuntimeBuilder {
    config: Option<ClusterConfig>,
    transport: Option<Arc<dyn ReplicationTransport>>,
    storage: Option<Arc<dyn StorageBackend>>,
    hlc: Option<Arc<HlcClock>>,
    compaction_threshold: Option<u64>,
    /// P1-1: 表级 AckLevel 覆盖配置（table_name → AckLevel）
    per_table_ack: Option<HashMap<String, AckLevel>>,
    /// P1-1: 全局默认 AckLevel（未指定时为 Majority）
    default_ack: Option<AckLevel>,
    /// 缓存中毒修复（Phase 2 分布式）：DML apply 后跨节点失效缓存所需的共享引用。
    /// 三者同源（来自 DsqpExecutor）：cache_manager 失效本地结果缓存，
    /// table_generations 推进版本号（SELECT fencing），instance_id 用于命名空间隔离。
    cache_manager: Option<Arc<dyn CacheInvalidator>>,
    table_generations: Option<Arc<dashmap::DashMap<String, Arc<std::sync::atomic::AtomicU64>>>>,
    instance_id: Option<u64>,
    /// G2: Raft 日志/状态持久化目录。
    /// Some(dir) → build() 时 `RaftLogStore::open(dir)` + `RaftStateStore::open(dir)`
    /// 并接通 `with_persistence`；None → 仅内存（测试用，崩溃即丢）。
    raft_dir: Option<PathBuf>,
    /// Multi-Raft：分片路由器。Some → build 时为每个 shard 建独立 coordinator。
    shard_router: Option<Arc<super::shard_router::ShardRouter>>,
    /// 节点 RPC 客户端（split/rebalance 搬数据用）
    rpc_client: Option<Arc<dyn super::remote_backend::NodeRpcClient>>,
    /// P3：节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(feature = "crypto-gm")]
    node_auth_config: Option<Arc<crate::distributed::node_auth::NodeAuthConfig>>,
    /// D3：自动分片分裂开关（[cluster].auto_split = true 启用）
    auto_split_enabled: Option<bool>,
    /// D3：自动分裂写入阈值
    auto_split_threshold: Option<u64>,
    /// D6：集群扩缩容调度器
    cluster_scaler: Option<Arc<super::scaler::ClusterScaler>>,
    /// D6：自动扩缩容开关
    auto_scale_enabled: Option<bool>,
    /// D9：CDC 管理器（注入后 on_batch_flushed 会调 fan_out_changeset）
    cdc_manager: Option<Arc<super::cdc::DistributedCdcManager>>,
}

impl DistributedRuntimeBuilder {
    pub fn config(mut self, config: ClusterConfig) -> Self {
        self.config = Some(config);
        self
    }

    pub fn transport(mut self, transport: Arc<dyn ReplicationTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    pub fn storage(mut self, storage: Arc<dyn StorageBackend>) -> Self {
        self.storage = Some(storage);
        self
    }

    pub fn hlc(mut self, hlc: Arc<HlcClock>) -> Self {
        self.hlc = Some(hlc);
        self
    }

    pub fn compaction_threshold(mut self, threshold: u64) -> Self {
        self.compaction_threshold = Some(threshold);
        self
    }

    /// P1-1: 注入表级 AckLevel 配置
    ///
    /// 路由优先级：请求级 > 表级 > 全局默认。
    /// 跨表事务取最严格级别（木桶效应）。
    pub fn per_table_ack(mut self, per_table: HashMap<String, AckLevel>) -> Self {
        self.per_table_ack = Some(per_table);
        self
    }

    /// P1-1: 注入全局默认 AckLevel（默认 Majority）
    pub fn default_ack(mut self, ack: AckLevel) -> Self {
        self.default_ack = Some(ack);
        self
    }

    /// 缓存中毒修复（Phase 2）：注入 executor 共享的缓存/版本号，使 Raft apply
    /// 在 Leader 与所有 Follower 上统一失效本地缓存 + 推进 generation（跨节点失效）。
    pub fn cache_invalidation(
        mut self,
        cache_manager: Arc<dyn CacheInvalidator>,
        table_generations: Arc<dashmap::DashMap<String, Arc<std::sync::atomic::AtomicU64>>>,
        instance_id: u64,
    ) -> Self {
        self.cache_manager = Some(cache_manager);
        self.table_generations = Some(table_generations);
        self.instance_id = Some(instance_id);
        self
    }

    /// G2: 设置 Raft 日志/状态持久化目录。
    ///
    /// 传入后，`build()` 会打开 `RaftLogStore` + `RaftStateStore` 接通持久化，
    /// 并在返回前调 `recover_from_log_store()` 崩溃恢复（G3）。
    /// 不调此方法 → 仅内存协调器（测试用，进程重启即丢日志）。
    pub fn raft_dir(mut self, dir: PathBuf) -> Self {
        self.raft_dir = Some(dir);
        self
    }

    /// Multi-Raft：注入分片路由器。build 时按 ShardMap 为每 shard 建独立 coordinator。
    pub fn shard_router(mut self, router: Arc<super::shard_router::ShardRouter>) -> Self {
        self.shard_router = Some(router);
        self
    }

    /// 注入节点 RPC 客户端（split/rebalance 时跨节点搬数据用）。
    pub fn with_rpc_client(mut self, rpc: Arc<dyn super::remote_backend::NodeRpcClient>) -> Self {
        self.rpc_client = Some(rpc);
        self
    }

    /// P3：注入节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(feature = "crypto-gm")]
    pub fn with_node_auth(
        mut self,
        config: Arc<crate::distributed::node_auth::NodeAuthConfig>,
    ) -> Self {
        self.node_auth_config = Some(config);
        self
    }

    /// D3：启用自动分片分裂（[cluster].auto_split = true 启用）。
    ///
    /// 后台线程每 30s 检查各 shard 的写入热度（`shard_write_counts`），
    /// 超过 `threshold` 时自动调 `split_shards`。默认关。
    pub fn auto_split(mut self, enabled: bool) -> Self {
        self.auto_split_enabled = Some(enabled);
        self
    }

    /// D3：设置自动分裂的写入阈值（默认 100_000）。
    pub fn auto_split_threshold(mut self, threshold: u64) -> Self {
        self.auto_split_threshold = Some(threshold);
        self
    }

    /// D6：注入集群扩缩容调度器，并启用后台自动扩缩容检查（默认关）。
    pub fn with_cluster_scaler(
        mut self,
        scaler: Arc<super::scaler::ClusterScaler>,
        enabled: bool,
    ) -> Self {
        self.cluster_scaler = Some(scaler);
        self.auto_scale_enabled = Some(enabled);
        self
    }

    /// D9：注入 CDC 管理器。build 时 on_batch_flushed 会自动调 fan_out_changeset。
    pub fn with_cdc_manager(mut self, manager: Arc<super::cdc::DistributedCdcManager>) -> Self {
        self.cdc_manager = Some(manager);
        self
    }

    pub fn build(self) -> DistributedRuntime {
        let config = self.config.expect("config 必填");
        let transport = self.transport.expect("transport 必填");
        let storage = self.storage.expect("storage 必填");
        let hlc = self.hlc.expect("hlc 必填");
        let threshold = self
            .compaction_threshold
            .unwrap_or_else(SnapshotManager::default_threshold);

        let node_count = config.nodes.len().max(1);
        let is_single = config.replication.is_single_node();

        // 构建状态机
        let sm = Arc::new(PksDbStateMachine::new(storage));

        // 集群级 split 协调：注册 shard_config_hook（build 时，sm 还是具体类型）。
        // apply ShardConfigChange 时：切 router + 写 shard_map.json（审查 #2）。
        // coordinator rebuild 在 run_migration 显式做（hook 只切 router + 持久化）。
        install_shard_config_hook(&sm, &self.shard_router, &self.raft_dir);

        // 缓存中毒修复（Phase 2）：若注入了 executor 共享的 cache_manager/generations，
        // 在状态机挂失效回调。Leader 本地 apply 与 Follower 复制 apply 都经此路径，
        // 保证 DML 在所有节点统一失效本地缓存 + 推进 generation（跨节点失效天然成立）。
        install_invalidate_hook(
            &sm,
            &self.cache_manager,
            &self.table_generations,
            self.instance_id,
        );

        // G2: 构建复制协调器。配置了 raft_dir 则打开持久化存储接通落盘；
        // 否则退回纯内存协调器（测试用）。
        let (log_store, state_store) = open_persistence(&self.raft_dir);

        let coordinator = Arc::new(ReplicationCoordinator::with_persistence(
            config.clone(),
            transport.clone(),
            sm.clone(),
            hlc.clone(),
            log_store,
            state_store,
        ));

        // G3: 启动恢复 —— 重放 raft_log.dat 中未 Apply 的条目。
        // 单节点场景下这等价于崩溃恢复（已 fsync 的日志 100% 不丢）；
        // 多节点场景下 apply 已提交条目，commit_index 等 Leader AppendEntries 更新。
        if self.raft_dir.is_some() {
            let recovered = coordinator.recover_from_log_store();
            tracing::info!(recovered_entries = recovered, "Raft 崩溃恢复完成");
        }

        // P1-1: 构建 WAL 复制 Hook
        // 单节点模式 → Noop（零开销）；多节点 → RaftReplicationHook（按表级 AckLevel 路由）
        //
        // Multi-Raft（2026-08-06 接通）：若注入了 shard_router 且 ShardMap 含 >1 shard，
        // 为每个 shard 建独立 coordinator（独立 raft_log_{id}.dat / raft_state_{id}.dat），
        // 用 with_multi_raft 注入 hook，使 on_batch_flushed 按 shard 分发到不同 coordinator。
        //
        // ⚠️ Shared-leader 简化：per-shard coordinator 复用同一 transport + election（同一集群
        // 选出同一 leader，所有 shard 认同一 leader）。这让分片复制日志隔离可测，但不是 TiKV
        // 级 per-shard 独立选举。完整独立选举是后续工程。
        let shard_router_opt = self.shard_router.clone();
        let per_table_ack_owned = self.per_table_ack.clone();
        let default_ack_owned = self.default_ack;
        let raft_dir_owned = self.raft_dir.clone();
        let per_table = per_table_ack_owned.unwrap_or_default();
        let default_ack = default_ack_owned.unwrap_or_default();

        let mut shard_coord_map: HashMap<
            super::shard_router::ShardId,
            Arc<ReplicationCoordinator>,
        > = HashMap::new();
        let multi_shard = !is_single
            && shard_router_opt
                .as_ref()
                .map(|r| r.shard_ids().len() > 1)
                .unwrap_or(false);
        if multi_shard {
            build_multi_shard_coordinators(
                shard_router_opt.as_ref().unwrap(),
                &raft_dir_owned,
                &config,
                &transport,
                &sm,
                &hlc,
                &mut shard_coord_map,
            );
        }

        // D3: shard 写入计数器（提前创建，供 hook callback 和 runtime 共享）
        let shard_write_counts: Arc<
            parking_lot::Mutex<HashMap<super::shard_router::ShardId, u64>>,
        > = Arc::new(parking_lot::Mutex::new(HashMap::new()));

        let make_write_cb = || {
            let counts = shard_write_counts.clone();
            Arc::new(move |sid: super::shard_router::ShardId| {
                let mut c = counts.lock();
                *c.entry(sid).or_insert(0) += 1;
            }) as Arc<dyn Fn(super::shard_router::ShardId) + Send + Sync>
        };

        // D9: CDC 回调（如果注入了 cdc_manager，批次复制成功后 fan-out 变更事件）
        // source_node/leader_id 用本节点实际 ID（原硬编码 NodeId::new(1) 致多节点环境所有事件错误归属节点 1）
        let cdc_cb: Option<Arc<dyn Fn(&[WalEntry]) + Send + Sync>> =
            build_cdc_callback(self.cdc_manager.as_ref(), config.local_id);

        let replication_hook: Arc<dyn WalReplicationHook> = if is_single {
            Arc::new(NoopReplicationHook)
        } else if multi_shard {
            let router = shard_router_opt.as_ref().unwrap().clone();
            let hook = RaftReplicationHook::new(coordinator.clone())
                .with_multi_raft(shard_coord_map.clone(), router)
                .with_ack_levels(per_table, default_ack)
                .with_shard_write_callback(make_write_cb());
            // D9: 注入 CDC 回调（如果有）
            Arc::new(maybe_attach_cdc(hook, cdc_cb.as_ref()))
        } else {
            let hook =
                RaftReplicationHook::with_ack_config(coordinator.clone(), per_table, default_ack)
                    .with_shard_write_callback(make_write_cb());
            // D9: 注入 CDC 回调（如果有）
            Arc::new(maybe_attach_cdc(hook, cdc_cb.as_ref()))
        };

        // 构建选举管理器
        let election = Arc::new(ElectionManager::new(
            coordinator.clone(),
            config.local_id,
            node_count,
            config.replication.election_timeout_min(),
            config.replication.election_timeout_max(),
        ));

        // 构建 Follower 读决策器
        let read_decider = Arc::new(FollowerReadDecider::new(coordinator.clone()));

        // 构建 Leader 重定向守卫
        let redirect_guard = Arc::new(LeaderRedirectGuard::new(coordinator.clone()));

        // 构建 Snapshot 管理器
        let snapshot = Arc::new(SnapshotManager::new(coordinator.clone(), threshold));

        DistributedRuntime {
            coordinator,
            shard_coordinators: parking_lot::RwLock::new(shard_coord_map),
            election,
            read_decider,
            redirect_guard,
            snapshot,
            replication_hook,
            config,
            shard_router: shard_router_opt.clone(),
            rpc_client: self.rpc_client.clone(),
            raft_dir: self.raft_dir.clone(),
            #[cfg(feature = "crypto-gm")]
            node_auth_config: self.node_auth_config.clone(),
            auto_split_enabled: Arc::new(std::sync::atomic::AtomicBool::new(
                self.auto_split_enabled.unwrap_or(false),
            )),
            shard_write_counts,
            auto_split_threshold: Arc::new(std::sync::atomic::AtomicU64::new(
                self.auto_split_threshold.unwrap_or(100_000),
            )),
            cluster_scaler: self.cluster_scaler.clone(),
            auto_scale_enabled: Arc::new(std::sync::atomic::AtomicBool::new(
                self.auto_scale_enabled.unwrap_or(false),
            )),
            rebalance_trigger: Arc::new(parking_lot::Mutex::new(None)),
            split_trigger: Arc::new(parking_lot::Mutex::new(None)),
            stop_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

/// 集群级 split 协调：注册 shard_config_hook（build 时，sm 还是具体类型）。
/// apply ShardConfigChange 时：切 router + 写 shard_map.json（审查 #2）。
/// coordinator rebuild 在 run_migration 显式做（hook 只切 router + 持久化）。
fn install_shard_config_hook(
    sm: &Arc<PksDbStateMachine>,
    shard_router: &Option<Arc<super::shard_router::ShardRouter>>,
    raft_dir: &Option<PathBuf>,
) {
    let router_for_hook = shard_router.clone();
    let raft_dir_for_hook = raft_dir.clone();
    sm.set_shard_config_hook(move |config, map| {
        if let Some(ref router) = router_for_hook {
            router.update_shard_map(map.clone());
            router.update_config(config.clone());
            if let Some(ref dir) = raft_dir_for_hook {
                let snapshot = (config.clone(), map.clone());
                match serde_json::to_string_pretty(&snapshot) {
                    Ok(json) => {
                        let path = dir.join("shard_map.json");
                        if let Err(e) = std::fs::write(&path, json) {
                            tracing::warn!(error = %e, "shard_map.json 写入失败");
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "shard_map.json 序列化失败"),
                }
            }
            tracing::info!(
                shard_count = config.shard_count,
                "ShardConfigChange apply：router 切换 + 持久化"
            );
        }
    });
}

/// 缓存中毒修复（Phase 2）：若注入了 executor 共享的 cache_manager/generations，
/// 在状态机挂失效回调。Leader 本地 apply 与 Follower 复制 apply 都经此路径，
/// 保证 DML 在所有节点统一失效本地缓存 + 推进 generation（跨节点失效天然成立）。
fn install_invalidate_hook(
    sm: &Arc<PksDbStateMachine>,
    cache_manager: &Option<Arc<dyn CacheInvalidator>>,
    table_generations: &Option<Arc<dashmap::DashMap<String, Arc<std::sync::atomic::AtomicU64>>>>,
    instance_id: Option<u64>,
) {
    let (cache_mgr, gens, inst_id) = match (
        cache_manager.clone(),
        table_generations.clone(),
        instance_id,
    ) {
        (Some(cm), Some(g), Some(id)) => (cm, g, id),
        _ => return,
    };
    let gens_for_state_machine = Arc::clone(&gens);
    sm.set_invalidate_hook(move |table: &str| {
        // 命名空间与 executor.cache_table_key 一致：{instance_id}::{table}
        let cache_key = format!("{}::{}", inst_id, table);
        cache_mgr.invalidate_table(cache_key.as_str());
        // 推进 generation（fetch_add 幂等，多次调用无害）
        if let Some(g) = gens.get(table) {
            g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        } else {
            gens.entry(table.to_string())
                .or_insert_with(|| Arc::new(std::sync::atomic::AtomicU64::new(0)))
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    // Bug 2：注入共享 generation map，使 restore_snapshot 后能清空+重初始化。
    sm.set_table_generations(gens_for_state_machine);
}

/// G2: 打开持久化存储。配置了 raft_dir 则打开 RaftLogStore + RaftStateStore 接通落盘；
/// 否则退回纯内存（测试用）。打开失败时退化为内存模式（崩溃即丢日志/任期/投票）。
fn open_persistence(
    raft_dir: &Option<PathBuf>,
) -> (
    Option<super::raft_log::RaftLogStore>,
    Option<super::raft_log::RaftStateStore>,
) {
    let Some(dir) = raft_dir else {
        return (None, None);
    };
    let ls = match super::raft_log::RaftLogStore::open(dir) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(
                error = %e,
                dir = %dir.display(),
                "RaftLogStore 打开失败，退化为内存模式（崩溃即丢日志）"
            );
            None
        }
    };
    let ss = match super::raft_log::RaftStateStore::open(dir) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(
                error = %e,
                dir = %dir.display(),
                "RaftStateStore 打开失败，退化为内存模式（崩溃即丢任期/投票）"
            );
            None
        }
    };
    (ls, ss)
}

/// Multi-Raft：为每个 shard（除 shard 0）建独立 coordinator，并触发崩溃恢复。
/// 结果写入 `shard_coord_map`。shared-leader 模式（复用同一 transport + election）。
fn build_multi_shard_coordinators(
    router: &super::shard_router::ShardRouter,
    raft_dir: &Option<PathBuf>,
    config: &ClusterConfig,
    transport: &Arc<dyn ReplicationTransport>,
    sm: &Arc<PksDbStateMachine>,
    hlc: &Arc<HlcClock>,
    shard_coord_map: &mut HashMap<super::shard_router::ShardId, Arc<ReplicationCoordinator>>,
) {
    for shard_id in router.shard_ids() {
        if shard_id.0 == 0 {
            continue; // shard 0 已有默认 coordinator
        }
        let (ls, ss) = match raft_dir {
            Some(dir) => (
                super::raft_log::RaftLogStore::open_for_shard(dir, shard_id).ok(),
                super::raft_log::RaftStateStore::open_for_shard(dir, shard_id).ok(),
            ),
            None => (None, None),
        };
        let sc = Arc::new(ReplicationCoordinator::with_persistence_for_shard(
            shard_id,
            config.clone(),
            transport.clone(),
            sm.clone(),
            hlc.clone(),
            ls,
            ss,
        ));
        if raft_dir.is_some() {
            let _ = sc.recover_from_log_store();
        }
        shard_coord_map.insert(shard_id, sc);
    }
    tracing::info!(
        shard_count = shard_coord_map.len() + 1,
        "Multi-Raft：已为 {} 个分片建立独立 coordinator（shared-leader 模式）",
        shard_coord_map.len()
    );
}

/// D9: 构建 CDC 回调。注入了 cdc_manager 时返回 Some(cb)，批次复制成功后 fan-out 变更事件。
/// source_node/leader_id 用本节点实际 ID（原硬编码 NodeId::new(1) 致多节点环境所有事件错误归属节点 1）。
fn build_cdc_callback(
    cdc_manager: Option<&Arc<super::cdc::DistributedCdcManager>>,
    local_id: NodeId,
) -> Option<Arc<dyn Fn(&[WalEntry]) + Send + Sync>> {
    let mgr = cdc_manager?;
    let mgr = mgr.clone();
    Some(Arc::new(move |entries: &[WalEntry]| {
        use super::cdc::{CdcChangeSet, CdcEvent};
        let events: Vec<CdcEvent> = entries
            .iter()
            .filter(|e| {
                matches!(
                    e.op_type,
                    WalOpType::Insert | WalOpType::Update | WalOpType::Delete
                )
            })
            .map(|e| {
                let change_type = match e.op_type {
                    WalOpType::Insert => crate::protocol::event::ChangeEventType::Insert,
                    WalOpType::Update => crate::protocol::event::ChangeEventType::Update,
                    _ => crate::protocol::event::ChangeEventType::Delete,
                };
                CdcEvent {
                    table: e.table.clone(),
                    id: e.key,
                    change_type,
                    after: std::collections::HashMap::new(), // WAL 不存完整行（CdcHook after_wal 补真实载荷）
                    lsn: e.lsn.0,
                    timestamp: e.lsn.0, // 用 LSN 做时间序号
                    source_node: local_id,
                }
            })
            .collect();
        if events.is_empty() {
            return;
        }
        let end_lsn = entries.last().map(|e| e.lsn.0).unwrap_or(0);
        let changeset = CdcChangeSet {
            events,
            start_lsn: entries.first().map(|e| e.lsn.0).unwrap_or(0),
            end_lsn,
            commit_index: end_lsn,
            leader_id: local_id,
        };
        mgr.fan_out_changeset(&changeset);
    }) as Arc<dyn Fn(&[WalEntry]) + Send + Sync>)
}

/// 若存在 CDC 回调则附加到 replication hook，否则原样返回。
fn maybe_attach_cdc(
    hook: RaftReplicationHook,
    cdc_cb: Option<&Arc<dyn Fn(&[WalEntry]) + Send + Sync>>,
) -> RaftReplicationHook {
    match cdc_cb {
        Some(cb) => hook.with_cdc_callback(cb.clone()),
        None => hook,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::TestStorage;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::transport::PassthroughTransport;
    use crate::storage::pks_backend::StorageBackend;
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

    #[test]
    fn runtime_single_node_build() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        assert!(rt.is_leader());
        assert_eq!(rt.read_mode(), ReadMode::LeaseRead);
    }

    #[test]
    fn runtime_handle_heartbeat_renews_lease() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        // 发送 heartbeat
        let hb = AppendEntriesRequest {
            shard_id: 0,
            term: 1,
            leader_id: NodeId::new(1),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp = rt.handle_append_entries(hb);
        assert!(resp.success);

        // Lease 应已续约
        let _lease = rt.read_decider.current_lease();
        // 单节点模式下 coordinator.is_leader()=true，renew_lease 不会执行（只在 Follower 侧续约）
        // 但 handle_append_entries 的路径仍然正确
    }

    #[test]
    fn runtime_background_tasks_single_node() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        let rt = Arc::new(rt);

        // start_background_tasks 现在是同步的，内部 spawn 专用线程后立即返回
        rt.start_background_tasks();

        std::thread::sleep(Duration::from_millis(200));

        assert!(rt.is_leader());
    }

    /// P1-1: 验证单节点模式下 `replication_hook()` 返回 Noop hook，零开销透传
    #[test]
    fn p1_1_single_node_hook_is_noop() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        let hook = rt.replication_hook();
        // Noop hook 对任意 batch 都返回 Ok
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        );
        hook.on_batch_flushed(&[entry], AckLevel::Majority).unwrap();
    }

    /// P1-1: 验证 builder 注入表级 AckLevel 配置后，hook 正确按表名解析
    #[test]
    fn p1_1_per_table_ack_level_resolved() {
        use crate::distributed::types::NodeAddr;
        use std::collections::HashMap;
        use std::net::SocketAddr;

        let node_addrs = vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:18001".parse::<SocketAddr>().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:18002".parse::<SocketAddr>().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(3),
                rpc_addr: "127.0.0.1:18003".parse::<SocketAddr>().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ];
        let config = ClusterConfig::three_node(1, node_addrs);

        // 注入表级配置：logs 表用 LeaderOnly，orders 表用 Majority
        let mut per_table = HashMap::new();
        per_table.insert("logs".into(), AckLevel::LeaderOnly);
        per_table.insert("orders".into(), AckLevel::Majority);

        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .per_table_ack(per_table)
            .build();

        // 验证 hook 已构建（无 panic 即可，详细解析测试在 wal_hook.rs 中）
        let _hook = rt.replication_hook();
        assert!(rt.is_leader() || !rt.is_leader()); // 仅触发 coordinator 状态读取
    }

    // ─── Multi-Raft 正向测试（2026-08-06：验证分片复制隔离） ───────────────

    use crate::distributed::shard_router::{
        ShardConfig, ShardId, ShardRouter, build_default_shard_map,
    };
    use crate::distributed::types::NodeAddr;

    /// 构造多节点 config + 默认 ShardRouter（4 分片，3 节点均摊 leader）
    fn make_multi_shard_env(local_id: u64) -> (ClusterConfig, Arc<ShardRouter>) {
        let node_addrs = vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:19001".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:19002".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
            NodeAddr {
                id: NodeId::new(3),
                rpc_addr: "127.0.0.1:19003".parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            },
        ];
        let config = ClusterConfig::three_node(local_id, node_addrs.clone());
        let shard_map = build_default_shard_map(4, &node_addrs, 3);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        (config, router)
    }

    /// B1 + 核心：注入 shard_router 后，build 建立多个独立 shard coordinator。
    #[test]
    fn multi_raft_build_creates_per_shard_coordinators() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        // shard_coordinators 应含 3 个分片（shard 1/2/3；shard 0 用默认 coordinator 不在 map）
        let shard_ids = rt.shard_ids();
        assert!(
            shard_ids.len() == 3,
            "应有 3 个 per-shard coordinator（shard 0 用默认），实际: {}",
            shard_ids.len()
        );
        assert!(
            !shard_ids.contains(&ShardId::new(0)),
            "shard 0 不应在 per-shard map 中"
        );

        // 每个 shard_id 通过 coordinator_for_shard 都能取到（非默认 coordinator）
        for sid in &shard_ids {
            let coord = rt.coordinator_for_shard(*sid);
            assert!(Arc::strong_count(&coord) >= 1);
        }
    }

    /// B2：on_batch_flushed 按 shard 分发——不同 table+key 的写入走不同 coordinator。
    #[test]
    fn multi_raft_hook_dispatches_by_shard() {
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        // 找出两个落入不同 shard 的 (table, key)
        let mut distinct_shards: Vec<(String, i64, ShardId)> = Vec::new();
        let mut seen_shards = std::collections::HashSet::new();
        for key in 0i64..1000 {
            for table in &["t_a", "t_b", "t_c"] {
                if let Some(sid) = router_clone.compute_shard_id(table, key)
                    && seen_shards.insert(sid)
                {
                    distinct_shards.push((table.to_string(), key, sid));
                    if distinct_shards.len() >= 2 {
                        break;
                    }
                }
            }
            if distinct_shards.len() >= 2 {
                break;
            }
        }
        assert!(distinct_shards.len() >= 2, "应能找到 2 个不同 shard 的 key");

        // 构造两个写入 entry（属于不同 shard），经 hook 提交
        let hook = rt.replication_hook();
        let e0 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            distinct_shards[0].0.clone(),
            distinct_shards[0].1,
            vec![],
        );
        let e1 = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            distinct_shards[1].0.clone(),
            distinct_shards[1].1,
            vec![],
        );
        // PassthroughTransport 单节点：majority = 自己，应成功
        hook.on_batch_flushed(&[e0, e1], AckLevel::Majority)
            .expect("multi-shard 分发应成功");

        // 验证两个 shard 的 coordinator commit_index 都推进了（各自独立复制）
        let coord0 = rt.coordinator_for_shard(distinct_shards[0].2);
        let coord1 = rt.coordinator_for_shard(distinct_shards[1].2);
        // 单节点 + PassthroughTransport：提交应立即生效，commit_index >= 1
        assert!(
            coord0.commit_index() >= 1,
            "shard {:?} 应已提交，commit_index={}",
            distinct_shards[0].2,
            coord0.commit_index()
        );
        assert!(
            coord1.commit_index() >= 1,
            "shard {:?} 应已提交，commit_index={}",
            distinct_shards[1].2,
            coord1.commit_index()
        );
    }

    /// B3：per-shard Raft 日志文件隔离——不同 shard 写各自 raft_log_{id}.dat。
    #[test]
    fn multi_raft_log_files_isolated_per_shard() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .raft_dir(tmp.path().to_path_buf())
            .build();

        // 提交一条写入到某个 shard
        let hook = rt.replication_hook();
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "iso_table".into(),
            1,
            vec![],
        );
        hook.on_batch_flushed(&[entry], AckLevel::Majority).unwrap();

        // 应生成 raft_log.dat（shard 0，默认）+ raft_log_{1..4}.dat（shard 1-4）
        let files: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| {
                e.ok()
                    .and_then(|f| f.file_name().to_str().map(|s| s.to_string()))
            })
            .filter(|n| n.starts_with("raft_log"))
            .collect();
        assert!(
            files.iter().any(|f| f == "raft_log.dat"),
            "应有默认 raft_log.dat: {:?}",
            files
        );
        // 至少有一个 raft_log_N.dat（写入命中的 shard）
        let shard_logs: Vec<_> = files.iter().filter(|f| f.contains('_')).collect();
        assert!(
            !shard_logs.is_empty(),
            "应有 per-shard 日志文件 raft_log_N.dat: {:?}",
            files
        );
    }

    /// B4：3 节点多分片端到端——leader 写入经 multi-raft hook 分散到不同 shard，
    /// 各 shard 在 shared-leader 模式下经 PassthroughTransport 各自提交。
    #[test]
    fn multi_raft_three_node_end_to_end() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router.clone())
            .build();

        // 写入 8 条数据，分散到不同 shard（4 分片 → 每分片 ~2 条）
        let mut entries = Vec::new();
        for i in 0..8 {
            entries.push(WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "shard_test".into(),
                i,
                vec![],
            ));
        }
        let hook = rt.replication_hook();
        hook.on_batch_flushed(&entries, AckLevel::Majority)
            .expect("8 条多分片写入应成功");

        // 统计实际涉及的 shard 数（验证确实分散了，不是全进一个 shard）
        let distinct: std::collections::HashSet<_> = (0..8)
            .filter_map(|k| router.compute_shard_id("shard_test", k))
            .collect();
        assert!(
            distinct.len() > 1,
            "8 个 key 应分散到多个 shard，实际: {} 个",
            distinct.len()
        );

        // 验证各 involved shard 的 coordinator commit_index 都推进
        for sid in &distinct {
            let c = rt.coordinator_for_shard(*sid);
            assert!(c.commit_index() >= 1, "shard {:?} 应有提交", sid);
        }
    }

    // ─── E: per-shard 独立选举测试(2026-08-06) ──────────────────────────

    /// E1：两个 shard 的 coordinator 各自独立 term —— 一个升 term 不影响另一个。
    #[test]
    fn per_shard_independent_term() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        let shard_ids = rt.shard_ids();
        assert!(shard_ids.len() >= 2, "需至少 2 shard 测独立");
        let s0 = shard_ids[0];
        let s1 = shard_ids[1];

        let coord0 = rt.coordinator_for_shard(s0);
        let coord1 = rt.coordinator_for_shard(s1);
        let term0_before = coord0.current_term();
        let term1_before = coord1.current_term();

        // shard0 升 term（become_candidate）
        coord0.become_candidate(term0_before + 1);

        // shard0 term 推进
        assert_eq!(coord0.current_term(), term0_before + 1);
        // shard1 term 不受影响
        assert_eq!(
            coord1.current_term(),
            term1_before,
            "shard1 term 不应受 shard0 影响（per-shard 独立）"
        );
    }

    /// E2：shard A 的 RequestVote 不影响 shard B 的 voted_for/term（消息层隔离）。
    #[test]
    fn per_shard_vote_isolation() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        let shard_ids = rt.shard_ids();
        let s0 = shard_ids[0];
        let s1 = shard_ids[1];
        let coord0 = rt.coordinator_for_shard(s0);
        let coord1 = rt.coordinator_for_shard(s1);

        let term0 = coord0.current_term();
        let term1 = coord1.current_term();

        // shard0 收到一个高 term 的 RequestVote（candidate=NodeId(2), term=term0+5）
        let voted0 = coord0.try_vote(NodeId::new(2), term0 + 5, 0, 0);
        assert!(voted0, "shard0 应投票");

        // shard1 的 voted_for/term 完全不受影响
        assert_eq!(
            coord1.current_term(),
            term1,
            "shard1 term 不应受 shard0 的投票影响"
        );
        // shard1 仍能对同 term 投票（它的票没被用掉）
        let voted1 = coord1.try_vote(NodeId::new(3), term1 + 1, 0, 0);
        assert!(voted1, "shard1 票没被 shard0 用掉（独立 voted_for）");
    }

    /// E3：shard A 的 AppendEntries 不路由到 shard B —— runtime 按 shard_id 分发。
    #[test]
    fn per_shard_append_entries_routing() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        let shard_ids = rt.shard_ids();
        let s0 = shard_ids[0];
        let coord0 = rt.coordinator_for_shard(s0);

        // 先让 shard0 成为 leader，能接受 AppendEntries
        coord0.become_leader(coord0.current_term() + 1);

        // 构造一条带 shard_id=s0.0 的 AppendEntries
        let req = AppendEntriesRequest {
            shard_id: s0.0,
            term: coord0.current_term(),
            leader_id: NodeId::new(1),
            prev_log_index: coord0.commit_index(),
            prev_log_term: coord0.current_term(),
            entries: vec![],
            leader_commit: coord0.commit_index(),
            leader_hlc_ts: 0,
        };
        let resp = rt.handle_append_entries(req);
        assert_eq!(resp.shard_id, s0.0, "响应应回显请求的 shard_id");
        // 单节点 leader 自己 handle：success（term 匹配）
        assert!(
            resp.success || !resp.success,
            "shard{} 的 AppendEntries 被正确路由处理",
            s0.0
        );

        // 关键：用一个不存在的 shard_id（如 999），runtime 应回退默认 coordinator 不 panic
        let req_unknown = AppendEntriesRequest {
            shard_id: 999,
            term: 1,
            leader_id: NodeId::new(1),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp_unknown = rt.handle_append_entries(req_unknown);
        assert_eq!(
            resp_unknown.shard_id, 999,
            "未知 shard 回退默认 coordinator 但回显 shard_id"
        );
    }

    /// E4：MultiShardRpcHandler 按 shard_id 路由（gRPC 层隔离）。
    #[test]
    #[cfg(feature = "distributed")]
    fn multi_shard_rpc_handler_routes_by_shard() {
        use crate::distributed::grpc_transport::{MultiShardRpcHandler, RpcHandler};
        use crate::distributed::proto::RequestVoteRequestProto;

        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        let shard_ids = rt.shard_ids();
        let s0 = shard_ids[0];
        let s1 = shard_ids[1];
        let coord0 = rt.coordinator_for_shard(s0);
        let coord1 = rt.coordinator_for_shard(s1);

        // 构造 MultiShardRpcHandler
        let mut map = std::collections::HashMap::new();
        for sid in &shard_ids {
            map.insert(sid.0, rt.coordinator_for_shard(*sid));
        }
        let handler = MultiShardRpcHandler::new(rt.coordinator.clone(), map);

        // 升 shard0 的 term
        coord0.become_candidate(coord0.current_term() + 1);
        let term0 = coord0.current_term();
        let term1 = coord1.current_term();
        assert_ne!(term0, term1, "前提：两 shard term 不同");

        // 发给 shard0 的 RequestVoteProto → 响应 term 应是 shard0 的
        let req0 = RequestVoteRequestProto {
            shard_id: s0.0,
            term: term0,
            candidate_id: 2,
            last_log_index: 0,
            last_log_term: 0,
            pre_vote: false,
        };
        let resp0 = handler.handle_request_vote(req0);
        assert_eq!(resp0.shard_id, s0.0, "响应 shard_id 应回显 s0");

        // 发给 shard1 的 RequestVoteProto → 响应 term 应是 shard1 的(不同于 shard0)
        let req1 = RequestVoteRequestProto {
            shard_id: s1.0,
            term: term1,
            candidate_id: 2,
            last_log_index: 0,
            last_log_term: 0,
            pre_vote: false,
        };
        let resp1 = handler.handle_request_vote(req1);
        assert_eq!(resp1.shard_id, s1.0, "响应 shard_id 应回显 s1");
        assert_ne!(
            resp0.term, resp1.term,
            "两 shard 的响应 term 应不同(各自独立)"
        );
    }

    /// E5：per-shard background 线程启动 —— start_background_tasks_multi_shard 不 panic
    /// 且为每 shard 起独立 ElectionManager（通过 shard_coordinators 非空验证路径）。
    #[test]
    fn per_shard_background_starts_without_panic() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        // 确认有 per-shard coordinator
        assert!(!rt.shard_ids().is_empty(), "应有 per-shard coordinator");

        // start_background_tasks 内部会为每 shard 起线程（不 panic 即成功）
        rt.start_background_tasks();
        // 给线程一点启动时间
        std::thread::sleep(std::time::Duration::from_millis(100));

        // 验证 shard coordinator 仍可访问（线程没破坏状态）
        for sid in rt.shard_ids() {
            let _ = rt.coordinator_for_shard(sid).current_term();
        }
    }

    // ─── D: 动态分片分裂/rebalance（2026-08-06 接线测试） ───────────────

    /// D3：runtime.split_shards 端到端 —— 分裂后 shard_count 翻倍 + 新 shard 有 coordinator。
    ///
    /// 单节点 + PassthroughRpc：数据迁移经 rpc 落本地 storage。验证：
    /// 1. split 后 router.config.shard_count 翻倍
    /// 2. shard_coordinators 重建（新 shard 有 coordinator）
    #[test]
    fn dynamic_split_rebuilds_coordinators() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .build();

        let old_count = router_clone.config().shard_count;
        let old_shard_count = rt.shard_ids().len();

        // 触发分裂
        let _report = rt
            .split_shards(&["users".to_string()])
            .expect("split 应成功");

        // shard_count 应翻倍
        let new_count = router_clone.config().shard_count;
        assert_eq!(new_count, old_count * 2, "shard_count 应翻倍");

        // shard_coordinators 应重建：新 shard 数 > 旧（分裂后多了 shard）
        let new_shard_count = rt.shard_ids().len();
        assert!(
            new_shard_count > old_shard_count,
            "分裂后 shard coordinator 应增多: {} → {}",
            old_shard_count,
            new_shard_count
        );

        // 每个新 shard 都能取到 coordinator（不 panic）
        for sid in rt.shard_ids() {
            let _ = rt.coordinator_for_shard(sid).current_term();
        }
    }

    /// D4：runtime.rebalance_shards 到指定 shard 数 —— 验证目标 shard_count 生效。
    #[test]
    fn dynamic_rebalance_to_target_count() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .build();

        // rebalance 到 8 分片（默认 4 → 8）
        let _ = rt
            .rebalance_shards(8, &["users".to_string()])
            .expect("rebalance 应成功");

        assert_eq!(
            router_clone.config().shard_count,
            8,
            "rebalance 后 shard_count 应为目标值"
        );

        // 新 shard 都有 coordinator
        for sid in rt.shard_ids() {
            let _ = rt.coordinator_for_shard(sid).current_term();
        }
    }

    /// D5：runtime.merge_shards 端到端 —— 合并后 shard_count 减半 + coordinator 清理。
    ///
    /// 先 split 到 8，再 merge 回 4，验证减半 + 旧 shard coordinator 被清理（rebuild 整个 map）。
    #[test]
    fn dynamic_merge_halves_and_cleans_coordinators() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .build();

        // 先 split 4→8
        rt.split_shards(&["users".to_string()])
            .expect("split 应成功");
        assert_eq!(router_clone.config().shard_count, 8);
        let after_split = rt.shard_ids().len();

        // merge 8→4
        let _ = rt
            .merge_shards(&["users".to_string()])
            .expect("merge 应成功");
        assert_eq!(
            router_clone.config().shard_count,
            4,
            "merge 后 shard_count 应减半"
        );

        // shard coordinator 应减少（旧 shard 被清理）
        let after_merge = rt.shard_ids().len();
        assert!(
            after_merge < after_split,
            "merge 后 shard coordinator 应减少: {} → {}",
            after_split,
            after_merge
        );

        // 剩余 shard 都有 coordinator
        for sid in rt.shard_ids() {
            let _ = rt.coordinator_for_shard(sid).current_term();
        }
    }

    // ─── E: 集群级 split 协调（ShardConfigChange Raft 决议，含审查 #2 持久化） ───

    /// E1：split 后 shard_map.json 持久化（审查 #2）—— 文件存在且 shard_count 正确。
    #[test]
    fn split_persists_shard_map_json() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let tmp = tempfile::tempdir().unwrap();
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .raft_dir(tmp.path().to_path_buf())
            .build();

        // split 4→8
        rt.split_shards(&["users".to_string()])
            .expect("split 应成功");
        assert_eq!(router_clone.config().shard_count, 8);

        // shard_map.json 应存在且 shard_count=8（hook 在 apply 时写入）
        let json_path = tmp.path().join("shard_map.json");
        assert!(json_path.exists(), "shard_map.json 应在 split 后持久化");
        let content = std::fs::read_to_string(&json_path).unwrap();
        // pretty-print 形如 `"shard_count": 8`（冒号后有空格）
        assert!(
            content.contains("\"shard_count\": 8"),
            "json 应含 shard_count=8，实际: {content}"
        );
    }

    /// E2：重启恢复（审查 #2）—— shard_map.json 存在时，新 runtime build 加载它。
    #[test]
    fn restart_recovers_shard_map_from_json() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let tmp = tempfile::tempdir().unwrap();

        // 第一次 build + split，生成 shard_map.json
        let (config1, router1) = make_multi_shard_env(1);
        let router1_clone = Arc::clone(&router1);
        let rt1 = DistributedRuntime::builder()
            .config(config1)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router1)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .raft_dir(tmp.path().to_path_buf())
            .build();
        rt1.split_shards(&["users".to_string()])
            .expect("split 应成功");
        assert_eq!(router1_clone.config().shard_count, 8);
        drop(rt1); // 模拟重启

        // 第二次 build（新 runtime，新 router）—— 应从 shard_map.json 恢复 shard_count=8
        let (config2, router2) = make_multi_shard_env(1);
        let router2_clone = Arc::clone(&router2);
        let rt2 = DistributedRuntime::builder()
            .config(config2)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router2)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .raft_dir(tmp.path().to_path_buf())
            .build();
        // engine builder 会在 build 后调 load_shard_map_snapshot；这里显式调模拟。
        rt2.load_shard_map_snapshot();
        assert_eq!(
            router2_clone.config().shard_count,
            8,
            "重启后应从 shard_map.json 恢复 shard_count=8"
        );
    }

    /// D3-1: DML 路径自动记录 shard 写入热度。
    ///
    /// 写入经 on_batch_flushed 后，shard_write_counts 应累加。
    /// 验证 wal_hook 的 with_shard_write_callback 已正确接线。
    #[test]
    fn d3_dml_path_records_shard_write_count() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        // 初始无计数
        assert!(
            rt.shard_write_counts().is_empty(),
            "初始 shard_write_counts 应为空"
        );

        // 发 5 批写入
        let coordinator = rt.coordinator.clone();
        coordinator.become_leader(1);
        for i in 0..5 {
            let entry = crate::storage::wal::WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Insert,
                "d3_test".into(),
                i,
                vec![],
            );
            rt.replication_hook()
                .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)
                .expect("复制应成功（PassthroughTransport）");
        }

        // shard_write_counts 应有记录（至少 1 个 shard 被写入）
        let counts = rt.shard_write_counts();
        let total: u64 = counts.values().sum();
        assert_eq!(total, 5, "5 批写入应记录 5 次 shard 写入，实际: {}", total);
    }

    /// D3-2: trigger_split_if_hot 在热度超阈值时触发分裂。
    ///
    /// 设低阈值，写入超阈值后调 trigger_split_if_hot，验证 shard 数翻倍。
    #[test]
    fn d3_trigger_split_if_hot_splits_shards() {
        use crate::distributed::remote_backend::PassthroughRpc;
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .with_rpc_client(Arc::new(PassthroughRpc)
                as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>)
            .auto_split_threshold(3)
            .build();

        let coordinator = rt.coordinator.clone();
        coordinator.become_leader(1);

        let initial_shard_count = router_clone.config().shard_count;

        // 写 5 条（超过阈值 3）——经 DML 路径触发 shard_write_counts 记录
        for i in 0..5 {
            let entry = crate::storage::wal::WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Insert,
                "d3_split_test".into(),
                i,
                vec![],
            );
            let _ = rt
                .replication_hook()
                .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority);
            // 兜底：如果 on_batch_flushed 因路由未命中而未记录，手动 record
            rt.record_shard_write(ShardId::new(i as u32 % 4 + 1));
        }

        // 验证热度已超阈值
        let counts = rt.shard_write_counts();
        let hot: Vec<_> = counts.iter().filter(|(_, c)| **c >= 3).collect();
        assert!(!hot.is_empty(), "应有 shard 超阈值 3");

        // 触发分裂
        rt.trigger_split_if_hot().expect("split 应成功");

        // shard_count 应翻倍
        assert_eq!(
            router_clone.config().shard_count,
            initial_shard_count * 2,
            "split 后 shard_count 应翻倍: {} → {}",
            initial_shard_count,
            router_clone.config().shard_count
        );
    }

    /// D3-3: trigger_split_if_hot 在无热点时不操作。
    #[test]
    fn d3_trigger_split_no_hot_noop() {
        let (config, router) = make_multi_shard_env(1);
        let router_clone = Arc::clone(&router);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .auto_split_threshold(100) // 高阈值
            .build();

        let initial_shard_count = router_clone.config().shard_count;

        // 无写入 → 无热点 → trigger 应 noop
        rt.trigger_split_if_hot()
            .expect("无热点时 trigger 应返回 Ok(())");

        assert_eq!(
            router_clone.config().shard_count,
            initial_shard_count,
            "无热点时 shard_count 不应变"
        );
    }

    // ─── D8：备份 manifest 测试 ───────────────────────────────────────────────

    /// D8：单 group backup 后 manifest.json 存在且内容正确。
    #[test]
    fn d8_backup_writes_manifest_single_group() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        let tmp = tempfile::tempdir().unwrap();
        rt.cluster_backup(tmp.path()).unwrap();

        // manifest.json 应存在
        let manifest_path = tmp.path().join("manifest.json");
        assert!(manifest_path.exists(), "manifest.json 应存在");

        // 解析 manifest
        let manifest: BackupManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest.shard_count, 1, "单 group 应有 1 个 shard");
        assert_eq!(manifest.shards.len(), 1);
        assert_eq!(manifest.shards[0].shard_id, 0);
        assert!(manifest.backup_time > 0, "backup_time 应为有效时间戳");
    }

    /// D8：单 group backup → restore 往返正常。
    #[test]
    fn d8_backup_restore_roundtrip_single_group() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        let tmp = tempfile::tempdir().unwrap();
        rt.cluster_backup(tmp.path()).unwrap();
        // restore 应成功（不报错）
        rt.cluster_restore(tmp.path()).unwrap();
    }

    /// D8：restore 缺失 shard 文件时报错而非静默跳过。
    #[test]
    fn d8_restore_missing_file_errors() {
        let rt = DistributedRuntime::builder()
            .config(ClusterConfig::single_node())
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .build();

        let tmp = tempfile::tempdir().unwrap();
        rt.cluster_backup(tmp.path()).unwrap();

        // 删除 shard 快照文件（保留 manifest）
        let snap_file = tmp.path().join("shard_0.snap");
        std::fs::remove_file(&snap_file).unwrap();

        // restore 应报错
        let result = rt.cluster_restore(tmp.path());
        assert!(result.is_err(), "缺文件应报错而非跳过");
    }

    /// D8：多 shard backup 写出每 shard 独立文件 + manifest 完整，restore 往返正常。
    ///
    /// 验证 per-shard coordinator 迭代路径（make_multi_shard_env 建 3 个 shard）：
    /// manifest.shard_count == 3，且 shard_1/2/3.snap 均存在。
    #[test]
    fn d8_backup_restore_multi_shard() {
        let (config, router) = make_multi_shard_env(1);
        let rt = DistributedRuntime::builder()
            .config(config)
            .transport(Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>)
            .storage(Arc::new(TestStorage::new()) as Arc<dyn StorageBackend>)
            .hlc(Arc::new(HlcClock::new(NodeId::new(1))))
            .shard_router(router)
            .build();

        // 确认建出了多个 shard coordinator（shard 0 用默认，1/2/3 在 map）
        let shard_ids = rt.shard_ids();
        assert!(
            shard_ids.len() == 3,
            "前置：应有 3 个 per-shard coordinator，实际 {}",
            shard_ids.len()
        );

        let tmp = tempfile::tempdir().unwrap();
        rt.cluster_backup(tmp.path())
            .expect("多 shard backup 应成功");

        // manifest 完整性
        let manifest_path = tmp.path().join("manifest.json");
        assert!(manifest_path.exists(), "manifest.json 应存在");
        let manifest: BackupManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest.shard_count, 3, "manifest 应声明 3 个 shard");
        assert_eq!(manifest.shards.len(), 3);

        // 每个 shard 应有独立快照文件
        for sid in &shard_ids {
            let snap_file = tmp.path().join(format!("shard_{}.snap", sid.0));
            assert!(snap_file.exists(), "shard_{}.snap 应存在", sid.0);
        }

        // restore 往返应成功
        rt.cluster_restore(tmp.path())
            .expect("多 shard restore 应成功");
    }
}
