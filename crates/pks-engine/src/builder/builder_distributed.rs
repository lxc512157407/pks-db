use super::*;
impl PksDbBuilder {
    /// build 辅助：分布式运行时接线（transport/runtime/2PC/RemoteShardBackend 全构造）。
    /// 层次关系：PksDb.storage = RemoteShardBackend
    ///   ├─ local = 原始 storage（PaxBackend/BitcaskBackend）
    ///   ├─ hook → coordinator → state_machine.apply → 原始 storage
    ///   └─ rpc → 跨节点转发
    #[cfg(feature = "distributed")]
    #[allow(clippy::type_complexity)] // 返回 (runtime, 包装 storage) 二元组即装配契约
    pub(crate) fn build_distributed_runtime(
        &mut self,
        cluster_config: crate::distributed::types::ClusterConfig,
        local_storage: &Arc<dyn StorageBackend>,
        cluster_scaler: &mut Option<Arc<crate::distributed::scaler::ClusterScaler>>,
        hook_registry: Option<&Arc<crate::hooks::HookRegistry>>,
    ) -> PksResult<(
        Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
        Arc<dyn StorageBackend>,
    )> {
        let local_id = cluster_config.local_id;
        let node_count = cluster_config.nodes.len();
        let is_single = cluster_config.replication.is_single_node();

        // 1. 选择传输层（用户注入 > 默认值）：单节点 Passthrough，多节点 GrpcTransport
        let transport = self.build_transport(&cluster_config, is_single);

        // 2. 构造 DistributedRuntime（G2 raft_dir 落盘 + A1 hlc 提前 bind）
        let mut rt_builder = self.build_rt_builder(&cluster_config, local_storage, &transport);

        // Multi-Raft：多节点 + 非 stateless 时自动建默认 ShardMap（4 分片，均摊 leader）
        if !is_single && !self.stateless_mode {
            rt_builder = self.inject_default_shard_router(rt_builder, &cluster_config);
        }

        // 4. 选择 RPC 客户端（用户注入 > 默认值）—— 提前到 build 前，注入 runtime 供 split/rebalance
        let rpc = self.build_rpc_client(&cluster_config, is_single);
        rt_builder = rt_builder.with_rpc_client(rpc.clone());

        // D6: 配置驱动构造 ClusterScaler（stateless 注册/心跳；auto_scale 注入 runtime）
        if self.stateless_mode || self.auto_scale_enabled {
            *cluster_scaler = Some(self.build_cluster_scaler(&cluster_config));
        }
        // D9: 配置驱动构造 cdc_manager（用户未注入时，cdc_enabled=true 自动构造）
        if self.cdc_manager.is_none() && self.cdc_enabled {
            let mgr = Arc::new(crate::distributed::cdc::DistributedCdcManager::new(
                cluster_config.local_id,
            ));
            tracing::info!("D9: cdc_enabled=true, DistributedCdcManager auto-constructed");
            self.cdc_manager = Some(mgr);
        }

        // D3/D6/D9: 传递 auto_split / scaler / cdc_manager 到 rt_builder
        rt_builder = rt_builder
            .auto_split(self.auto_split_enabled)
            .auto_split_threshold(self.auto_split_threshold);
        if let Some(ref scaler) = *cluster_scaler {
            rt_builder =
                rt_builder.with_cluster_scaler(Arc::clone(scaler), self.auto_scale_enabled);
        }
        if let Some(ref mgr) = self.cdc_manager {
            rt_builder = rt_builder.with_cdc_manager(Arc::clone(mgr));
        }
        let runtime = rt_builder.build();

        // 3. 从 runtime 获取 hook（含表级 AckLevel 配置）
        let hook = runtime.replication_hook();

        // 对账钩子挂载（2026-09-05 审计 R3 接线）：多节点模式下 runtime 预装
        // 的 ReconciliationHook 注册进 HookRegistry——after_batch 每 1024 批对
        // 最近 64 条日志区间做链式摘要比对（PKS-RECON-V1），Follower 应答由
        // transport.reconcile 提供；分叉只告警不阻断（对账是观测面）。
        // 单节点/纯内存/显式禁用场景 runtime 侧为 None，天然跳过。
        if !is_single
            && std::env::var("PKS_RECONCILE_DISABLE")
                .map(|v| v != "1")
                .unwrap_or(true)
        {
            if let (Some(reg), Some(recon_hook)) = (
                hook_registry.as_ref().map(|r| Arc::clone(r)),
                runtime.reconciliation_hook(),
            ) {
                reg.register(recon_hook);
                tracing::info!("reconciliation hook mounted (after_batch, probe every 1024 batches)");
            }
        }

        // 5. 用 RemoteShardBackend 包装原始 storage（单节点跳过 2PC；多节点注入路由 + 2PC）
        let remote_backend = self.build_remote_backend(
            cluster_config,
            local_storage,
            &rpc,
            hook,
            &runtime.read_decider,
            local_id,
            is_single,
            hook_registry,
        )?;

        // CR-2026-09-06-E2：注册 Leader 路由同步回调——coordinator 确认/变更
        // Leader 时同步 RemoteShardBackend 的 leader_id（修 🔴-2 Follower 本地执行）。
        // runtime builder 已注册选举层回调（E1），此处叠加路由层（多播 Vec）。
        // RemoteShardBackend 内部是 parking_lot RwLock，回调幂等。
        runtime.coordinator.add_leader_change_hook({
            let backend_arc = remote_backend.clone();
            Arc::new(move |leader, term| match leader {
                Some(leader_id) => backend_arc.update_known_leader(leader_id, term),
                None => backend_arc.clear_known_leader(),
            })
        });

        // CR-2026-09-08-P3：per-shard Leader 认知接线（Multi-Raft）。各 shard 组
        // 独立选举，Leader 可能各不相同且不等于静态 ShardMap 分配——为每个
        // shard coordinator 注册路由回调，同步 RemoteShardBackend 的
        // per_shard_leader 表（resolve_target_node 优先于静态 ShardMap）。
        // shard 0 复用默认 coordinator，上面的集群级回调已覆盖（不重复注册）。
        if runtime.shard_router().is_some() {
            remote_backend.enable_per_shard_leader_tracking();
            // CR-2026-09-08-P18：注入 per-shard coordinator（转发环仲裁源）
            remote_backend.set_shard_coordinators(
                runtime.shard_coordinators_snapshot().into_iter().collect(),
            );
            for (shard_id, shard_coord) in runtime.shard_coordinators_snapshot() {
                shard_coord.add_leader_change_hook({
                    let backend_arc = remote_backend.clone();
                    Arc::new(move |leader, term| {
                        backend_arc.update_shard_leader(shard_id, leader, term)
                    })
                });
            }
            tracing::info!(
                shards = runtime.shard_ids().len(),
                "P3: per-shard leader routing wired, dynamic knowledge over static ShardMap"
            );
        }

        // 此处擦除为 dyn（调用方 build() 按 Arc<dyn StorageBackend> 消费）
        let remote_backend: Arc<dyn StorageBackend> = remote_backend;

        tracing::info!(
            %local_id,
            node_count,
            single_node = is_single,
            "distributed runtime enabled, storage wrapped as RemoteShardBackend"
        );

        // 集群级 split 协调：从 shard_map.json 恢复（审查 #2）。
        // shard_config_hook 在 runtime build() 内部注册（sm 还是具体类型时）。
        runtime.load_shard_map_snapshot();

        Ok((Some(Arc::new(runtime)), remote_backend))
    }

    /// build_distributed_runtime 辅助：选择传输层（用户注入 > 单节点 Passthrough > 多节点 gRPC）。
    #[cfg(feature = "distributed")]
    pub(crate) fn build_transport(
        &mut self,
        cluster_config: &crate::distributed::types::ClusterConfig,
        is_single: bool,
    ) -> Arc<dyn crate::distributed::transport::ReplicationTransport> {
        if let Some(t) = self.transport.take() {
            return t;
        }
        if is_single {
            return Arc::new(crate::distributed::transport::PassthroughTransport)
                as Arc<dyn crate::distributed::transport::ReplicationTransport>;
        }
        // 多节点：配置驱动自动启用 gRPC 传输（distributed feature 在 default 里）
        use crate::distributed::grpc_transport::GrpcTransport;
        let mut gt = GrpcTransport::new(cluster_config);
        #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
        if let Some(ref cfg) = self.node_auth_config {
            gt = gt.with_auth(Arc::new(
                crate::distributed::node_auth::NodeAuthenticator::new(Arc::clone(cfg)),
            ));
        }
        Arc::new(gt) as Arc<dyn crate::distributed::transport::ReplicationTransport>
    }

    /// build_distributed_runtime 辅助：构造 DistributedRuntime builder
    /// （G2 raft_dir 接通落盘 + A1 hlc 提前 bind + P3 节点 SM9 认证）。
    #[cfg(feature = "distributed")]
    pub(crate) fn build_rt_builder(
        &mut self,
        cluster_config: &crate::distributed::types::ClusterConfig,
        local_storage: &Arc<dyn StorageBackend>,
        transport: &Arc<dyn crate::distributed::transport::ReplicationTransport>,
    ) -> crate::distributed::runtime::DistributedRuntimeBuilder {
        let local_id = cluster_config.local_id;
        // A1: hlc 提前 bind，build 后注入 init_distributed_hlc，使 next_txn_id 走 HLC。
        let hlc = Arc::new(crate::distributed::hlc::HlcClock::new(local_id));
        crate::executor::init_distributed_hlc(Arc::clone(&hlc));
        let mut rt_builder = crate::distributed::runtime::DistributedRuntime::builder()
            .config(cluster_config.clone())
            .transport(Arc::clone(transport))
            .storage(Arc::clone(local_storage))
            .hlc(Arc::clone(&hlc));
        // G2: 传 raft_dir 接通 RaftLogStore/RaftStateStore 落盘 + 崩溃恢复。
        if let Some(ref path) = self.path {
            rt_builder = rt_builder.raft_dir(path.clone());
        }
        // P3：注入节点 SM9 认证配置
        #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
        if let Some(ref cfg) = self.node_auth_config {
            rt_builder = rt_builder.with_node_auth(Arc::clone(cfg));
        }
        rt_builder
    }

    /// build_distributed_runtime 辅助：注入默认 Multi-Raft ShardMap（4 分片，按节点数均摊 leader）。
    #[cfg(feature = "distributed")]
    pub(crate) fn inject_default_shard_router(
        &self,
        rt_builder: crate::distributed::runtime::DistributedRuntimeBuilder,
        cluster_config: &crate::distributed::types::ClusterConfig,
    ) -> crate::distributed::runtime::DistributedRuntimeBuilder {
        use crate::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
        let shard_nodes: Vec<crate::distributed::types::NodeAddr> = cluster_config.nodes.clone();
        let shard_map =
            build_default_shard_map(4, &shard_nodes, cluster_config.replication.node_count);
        let router = Arc::new(ShardRouter::new(
            Arc::new(ShardConfig::default()),
            shard_map,
            Vec::new(),
        ));
        rt_builder.shard_router(router)
    }

    /// build_distributed_runtime 辅助：选择 RPC 客户端（用户注入 > 单节点 Passthrough > 多节点 gRPC）。
    #[cfg(feature = "distributed")]
    pub(crate) fn build_rpc_client(
        &mut self,
        cluster_config: &crate::distributed::types::ClusterConfig,
        is_single: bool,
    ) -> Arc<dyn crate::distributed::remote_backend::NodeRpcClient> {
        if let Some(c) = self.rpc_client.take() {
            return c;
        }
        if is_single {
            use crate::distributed::remote_backend::PassthroughRpc;
            return Arc::new(PassthroughRpc);
        }
        // 多节点：配置驱动自动启用 gRPC RPC 客户端
        use crate::distributed::grpc_node_client::GrpcNodeClient;
        Arc::new(GrpcNodeClient::new(cluster_config))
            as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
    }

    /// build_distributed_runtime 辅助：构造 ClusterScaler（auto_scale 时注册节点 + 设目标数）。
    #[cfg(feature = "distributed")]
    pub(crate) fn build_cluster_scaler(
        &self,
        cluster_config: &crate::distributed::types::ClusterConfig,
    ) -> Arc<crate::distributed::scaler::ClusterScaler> {
        let scaler = Arc::new(crate::distributed::scaler::ClusterScaler::new());
        if self.auto_scale_enabled {
            for n in &cluster_config.nodes {
                let mut desc = crate::distributed::scaler::ComputeNodeDesc::new(n.id, n.rpc_addr);
                desc.state = crate::distributed::scaler::ComputeNodeState::Serving;
                scaler.register(desc);
            }
            scaler.set_target_count(cluster_config.nodes.len());
            tracing::info!(local_id = ?cluster_config.local_id, "D6: auto_scale=true, ClusterScaler constructed with nodes registered");
        }
        scaler
    }

    /// build_distributed_runtime 辅助：用 RemoteShardBackend 包装原始 storage。
    /// 单节点跳过 2PC；多节点构造 ShardRouter + TwoPhaseCoordinator 注入分片路由 + 跨分片 2PC。
    #[cfg(feature = "distributed")]
    #[allow(clippy::too_many_arguments)] // 9 参是分布式装配的完整依赖面，合并 struct 收益低
    pub(crate) fn build_remote_backend(
        &self,
        cluster_config: crate::distributed::types::ClusterConfig,
        local_storage: &Arc<dyn StorageBackend>,
        rpc: &Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
        hook: Arc<dyn crate::distributed::wal_hook::WalReplicationHook>,
        read_decider: &Arc<crate::distributed::leader_lease::FollowerReadDecider>,
        local_id: crate::distributed::types::NodeId,
        is_single: bool,
        hook_registry: Option<&Arc<crate::hooks::HookRegistry>>,
    ) -> PksResult<Arc<crate::distributed::remote_backend::RemoteShardBackend>> {
        // CR-2026-09-06-E2：返回具体类型（非 dyn）——调用方需注册 Leader 路由同步
        /// 回调（update_known_leader/clear_known_leader 是具体类型方法），
        /// 再由调用方擦除为 Arc<dyn StorageBackend>。
        if is_single {
            let mut backend = crate::distributed::remote_backend::RemoteShardBackend::new(
                Arc::clone(local_storage),
                cluster_config,
                hook,
                Arc::clone(rpc),
            )
            .with_read_decider(Arc::clone(read_decider));
            if let Some(reg) = hook_registry {
                backend = backend.with_hook_registry(Arc::clone(reg));
            }
            return Ok(Arc::new(backend));
        }
        // 多节点：构造默认分片路由（round-robin Leader 分配）+ 跨分片 2PC
        use crate::distributed::shard_router::{ShardConfig, ShardRouter, build_default_shard_map};
        let shard_config = Arc::new(ShardConfig {
            replication_factor: cluster_config.replication.node_count,
            ..ShardConfig::default()
        });
        let shard_map = build_default_shard_map(
            shard_config.shard_count,
            &cluster_config.nodes,
            shard_config.replication_factor,
        );
        let shard_router = Arc::new(ShardRouter::new(
            shard_config,
            shard_map,
            Vec::new(), // 无亲和性组（Phase 2 增强项）
        ));

        // CommitLog 路径：数据目录下 2pc_commit.log
        let commit_log_path = self
            .path
            .as_ref()
            .map(|p| p.join("2pc_commit.log"))
            .unwrap_or_else(|| std::path::PathBuf::from("2pc_commit.log"));

        // 🟡-3 修复：临时 CommitLog 创建失败也应返回 Err 而非 panic。
        // 磁盘满 / 容器只读 / 权限不足是生产常见场景（非极端），build() 已返回
        // PksResult，调用方可以处理错误。此前 expect 会导致进程崩溃。
        let commit_log = Arc::new(crate::distributed::two_phase::CommitLog::open(&commit_log_path)
            .or_else(|e| {
                tracing::warn!(error = %e, path = ?commit_log_path, "2PC commit log open failed, cross-shard txns will not persist");
                crate::distributed::two_phase::CommitLog::open(
                    std::env::temp_dir().join(format!("pks-2pc-{}.log", std::process::id())),
                )
            })?);
        let local_handle = Arc::new(crate::distributed::remote_backend::LocalBackendHandle::new(
            Arc::clone(local_storage),
        ))
            as Arc<dyn crate::distributed::two_phase::RemoteBackendHandle>;
        let two_phase = Arc::new(crate::distributed::two_phase::TwoPhaseCoordinator::new(
            commit_log,
            Arc::clone(&shard_router),
            local_id,
            Arc::clone(rpc),
            local_handle,
        ));

        let mut backend = crate::distributed::remote_backend::RemoteShardBackend::new(
            Arc::clone(local_storage),
            cluster_config,
            hook,
            Arc::clone(rpc),
        )
        .with_read_decider(Arc::clone(read_decider))
        .with_shard_router(shard_router)
        .with_two_phase(two_phase);
        if let Some(reg) = hook_registry {
            backend = backend.with_hook_registry(Arc::clone(reg));
        }
        Ok(Arc::new(backend))
    }

    pub(crate) fn create_storage(&self) -> PksResult<Arc<dyn StorageBackend>> {
        // P1-D5 结论 A：聚类模式（distributed + cluster_config）下 pax 引擎
        // **不打开本地 pax.wal**——Raft 日志（raft_log.dat）是唯一权威，引擎状态由
        // raft_log replay + snapshot 派生。本地 pax.wal 会造成双日志双 fsync，且其
        // 与 raft_log 的 checkpoint/截断时机不同步时引入越权漂移
        // （见 `PaxBackend::new_persistent_no_wal` 文档）。单节点/嵌入式（无
        // cluster_config）仍走带 pax.wal 的路径（PITR 本地恢复需要）。
        //
        // 注：本函数在 build() 中于 `self.cluster_config.take()` 之前调用，故此处
        // `self.cluster_config` 仍是 `Some`，可安全据此判定聚类模式。
        #[cfg(feature = "distributed")]
        let cluster_mode = self.cluster_config.is_some();
        #[cfg(not(feature = "distributed"))]
        let cluster_mode = false;
        if cluster_mode
            && self.engine == "pax"
            && let Some(path) = &self.path
        {
            return Ok(Arc::new(
                crate::storage::pax_backend::PaxBackend::open_path_no_wal(path)?,
            ));
        }
        // plan36 S2：opt-in lazy 开库——绕过插件工厂直连 PaxBackend::open_path_lazy
        // （插件 trait 面不为此加方法，避免波及 bitcask 等其他引擎实现）。
        // 此后 build() 的后续注入（block_persistence / tiered GC / hooks）照常进行，
        // 与工厂产物无异。
        if self.pax_lazy_open
            && self.engine == "pax"
            && let Some(path) = &self.path
        {
            return Ok(Arc::new(
                crate::storage::pax_backend::PaxBackend::open_path_lazy(path)?,
            ));
        }
        match &self.path {
            Some(path) => self
                .registry
                .create_persistent_backend_by(&self.engine, path),
            None => self.registry.create_memory_backend_by(&self.engine),
        }
        .map_err(|e| PksError::PluginError(e.to_string()))
    }
}
