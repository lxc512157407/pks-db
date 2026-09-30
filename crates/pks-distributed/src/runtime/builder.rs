use super::setup::{
    build_cdc_callback, build_multi_shard_coordinators, install_invalidate_hook,
    install_shard_config_hook, maybe_attach_cdc, open_persistence,
};
use super::{CacheInvalidator, DistributedRuntime};
use crate::distributed::election::ElectionManager;
use crate::distributed::hlc::HlcClock;
use crate::distributed::leader_lease::FollowerReadDecider;
use crate::distributed::leader_redirect::LeaderRedirectGuard;
use crate::distributed::replication::ReplicationCoordinator;
use crate::distributed::snapshot::SnapshotManager;
use crate::distributed::state_machine::PksDbStateMachine;
use crate::distributed::transport::ReplicationTransport;
use crate::distributed::types::{AckLevel, ClusterConfig};
use crate::distributed::wal_hook::{NoopReplicationHook, RaftReplicationHook, WalReplicationHook};
use crate::storage::pks_backend::StorageBackend;
use crate::storage::wal::WalEntry;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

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
    /// ① 上线条件（CR-2026-09-08）：多节点 + 无 raft_dir = 内存模式（崩溃即丢、
    /// 丢包缺口不可恢复，P6 边界）——默认拒绝构建；测试显式
    /// `allow_in_memory_distributed(true)` 声明接受。
    allow_in_memory_distributed: bool,
    /// Multi-Raft：分片路由器。Some → build 时为每个 shard 建独立 coordinator。
    shard_router: Option<Arc<crate::distributed::shard_router::ShardRouter>>,
    /// 节点 RPC 客户端（split/rebalance 搬数据用）
    rpc_client: Option<Arc<dyn crate::distributed::remote_backend::NodeRpcClient>>,
    /// P3：节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(feature = "crypto-gm")]
    node_auth_config: Option<Arc<crate::distributed::node_auth::NodeAuthConfig>>,
    /// D3：自动分片分裂开关（[cluster].auto_split = true 启用）
    auto_split_enabled: Option<bool>,
    /// D3：自动分裂写入阈值
    auto_split_threshold: Option<u64>,
    /// D6：集群扩缩容调度器
    cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    /// D6：自动扩缩容开关
    auto_scale_enabled: Option<bool>,
    /// D9：CDC 管理器（注入后 on_batch_flushed 会调 fan_out_changeset）
    cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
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

    /// ① 上线条件（CR-2026-09-08）：显式放行"多节点 + 内存模式"（测试场景）。
    /// 生产多节点部署必须配置 raft_dir（with_persistence），否则 build() 拒绝。
    pub fn allow_in_memory_distributed(mut self, allow: bool) -> Self {
        self.allow_in_memory_distributed = allow;
        self
    }

    /// Multi-Raft：注入分片路由器。build 时按 ShardMap 为每 shard 建独立 coordinator。
    pub fn shard_router(
        mut self,
        router: Arc<crate::distributed::shard_router::ShardRouter>,
    ) -> Self {
        self.shard_router = Some(router);
        self
    }

    /// 注入节点 RPC 客户端（split/rebalance 时跨节点搬数据用）。
    pub fn with_rpc_client(
        mut self,
        rpc: Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
    ) -> Self {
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
        scaler: Arc<crate::distributed::scaler::ClusterScaler>,
        enabled: bool,
    ) -> Self {
        self.cluster_scaler = Some(scaler);
        self.auto_scale_enabled = Some(enabled);
        self
    }

    /// D9：注入 CDC 管理器。build 时 on_batch_flushed 会自动调 fan_out_changeset。
    pub fn with_cdc_manager(
        mut self,
        manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
    ) -> Self {
        self.cdc_manager = Some(manager);
        self
    }

    pub fn build(self) -> DistributedRuntime {
        // ① 上线条件（CR-2026-09-08）：多节点 + 无 raft_dir 拒绝构建——
        // 内存模式崩溃即丢、丢包缺口不可恢复（P6 边界），不允许静默降级。
        // 单节点不受限；测试用 allow_in_memory_distributed 显式声明。
        if let Some(ref config) = self.config
            && !config.replication.is_single_node()
            && self.raft_dir.is_none()
            && !self.allow_in_memory_distributed
        {
            panic!(
                "CR-2026-09-08-上线条件①: 多节点分布式必须配置 raft_dir（with_persistence）
                 内存模式下崩溃即丢、丢包缺口不可恢复（P6 边界），拒绝静默降级。
                 测试场景请显式调用 .allow_in_memory_distributed(true) 声明接受。"
            );
        }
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

        // 对账钩子预装配（2026-09-05 审计 R3 接线）：多节点 + 未禁用时经
        // coordinator 通道构建检查器（Follower 应答走 transport.reconcile；
        // 分叉只告警不阻断，对账是观测面）。单节点 / 纯内存(无持久日志) /
        // PKS_RECONCILE_DISABLE=1 → None，诚实跳过（无副本或无可对账日志）。
        let reconciliation_hook = if !is_single
            && std::env::var("PKS_RECONCILE_DISABLE")
                .map(|v| v != "1")
                .unwrap_or(true)
        {
            let followers: Vec<crate::types::NodeId> = config
                .nodes
                .iter()
                .filter(|n| n.id != config.local_id)
                .map(|n| n.id)
                .collect();
            let checker = crate::reconciliation::ReconciliationChecker::with_coordinator(
                coordinator.clone(),
                Arc::clone(&transport),
                followers,
            );
            Some(Arc::new(
                crate::reconciliation::ReconciliationHook::with_checker(1024, 64, checker),
            ))
        } else {
            None
        };

        // G3: 启动恢复 —— 重放 raft_log.dat 中未 Apply 的条目。
        // 单节点场景下这等价于崩溃恢复（已 fsync 的日志 100% 不丢）；
        // 多节点场景下 apply 已提交条目，commit_index 等 Leader AppendEntries 更新。
        if self.raft_dir.is_some() {
            let recovered = coordinator.recover_from_log_store();
            tracing::info!(recovered_entries = recovered, "raft crash recovery completed");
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
            crate::distributed::shard_router::ShardId,
            Arc<ReplicationCoordinator>,
        > = HashMap::new();
        let multi_shard = !is_single
            && shard_router_opt
                .as_ref()
                .map(|r| r.shard_ids().len() > 1)
                .unwrap_or(false);
        if multi_shard {
            // multi_shard=true 蕴含 shard_router_opt=Some（上文条件已判定），
            // 原裸 unwrap 换 expect 带不变量说明，防止未来条件改动后静默 panic。
            let router = shard_router_opt
                .as_ref()
                .expect("multi_shard 为 true 时 shard router 必已装配");
            build_multi_shard_coordinators(
                router,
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
            parking_lot::Mutex<HashMap<crate::distributed::shard_router::ShardId, u64>>,
        > = Arc::new(parking_lot::Mutex::new(HashMap::new()));

        let make_write_cb = || {
            let counts = shard_write_counts.clone();
            Arc::new(move |sid: crate::distributed::shard_router::ShardId| {
                let mut c = counts.lock();
                *c.entry(sid).or_insert(0) += 1;
            }) as Arc<dyn Fn(crate::distributed::shard_router::ShardId) + Send + Sync>
        };

        // D9: CDC 回调（如果注入了 cdc_manager，批次复制成功后 fan-out 变更事件）
        // source_node/leader_id 用本节点实际 ID（原硬编码 NodeId::new(1) 致多节点环境所有事件错误归属节点 1）
        // 回调 trait object 的包装类型即线程安全契约。
        #[allow(clippy::type_complexity)]
        let cdc_cb: Option<Arc<dyn Fn(&[WalEntry]) + Send + Sync>> =
            build_cdc_callback(self.cdc_manager.as_ref(), config.local_id);

        let replication_hook: Arc<dyn WalReplicationHook> = if is_single {
            Arc::new(NoopReplicationHook)
        } else if multi_shard {
            let router = shard_router_opt
                .as_ref()
                .expect("multi_shard 为 true 时 shard router 必已装配")
                .clone();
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

        // CR-2026-09-06-E1/E2：装配 Leader 变化回调——把 coordinator 的 Leader 通知
        // 接到 ElectionManager（重置选举计时器，修 🔴-1 选举颠簸）。
        // 用 Weak 避免 coordinator ↔ ElectionManager 的 Arc 循环（election 强持有
        // coordinator）。RemoteShardBackend 的 Leader 路由同步（修 🔴-2）由
        // engine 侧 build_remote_backend 在拿到 runtime 后叠加注册——同一回调槽
        // 只能注册一个，两者合并为一个闭包在此注册（E2 部分在 engine builder，
        // 通过 DistributedRuntime::election/coordinator 的 pub 字段访问）。
        {
            let election_weak = Arc::downgrade(&election);
            coordinator.add_leader_change_hook(Arc::new(move |leader, term| {
                if let Some(em) = election_weak.upgrade() {
                    match leader {
                        Some(leader_id) => em.handle_leader_message(term, leader_id),
                        None => {} // step down：本侧状态已由 coordinator 更新，无需额外动作
                    }
                }
            }));
        }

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
            reconciliation_hook,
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
