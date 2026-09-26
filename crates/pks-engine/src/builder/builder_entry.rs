use super::*;
impl PksDbBuilder {
    /// 创建内存数据库 Builder。
    pub fn memory() -> Self {
        Self {
            path: None,
            engine: "pax".to_string(),
            pax_lazy_open: false,
            registry: Arc::new(registry_defaults()),
            registry_explicit: false,
            engine_explicit: false,
            #[cfg(feature = "distributed")]
            cluster_config: None,
            #[cfg(feature = "distributed")]
            transport: None,
            #[cfg(feature = "distributed")]
            rpc_client: None,
            unified_hooks: true,
            #[cfg(feature = "distributed")]
            shared_wal: None,
            #[cfg(feature = "distributed")]
            stateless_mode: false,
            #[cfg(feature = "distributed")]
            shard_router: None,
            #[cfg(feature = "distributed")]
            compute_node_id: None,
            #[cfg(feature = "distributed")]
            cluster_mode: crate::config::ClusterMode::default(),
            #[cfg(feature = "distributed")]
            auto_split_enabled: false,
            #[cfg(feature = "distributed")]
            auto_split_threshold: 100_000,
            #[cfg(feature = "distributed")]
            auto_scale_enabled: false,
            #[cfg(feature = "distributed")]
            cdc_enabled: false,
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            cxl_pool: None,
            #[cfg(feature = "distributed")]
            compute_cache_capacity: 10_000,
            #[cfg(feature = "distributed")]
            compute_cache_ttl: 30,
            #[cfg(feature = "distributed")]
            compute_local_cache: None,
            #[cfg(feature = "distributed")]
            cluster_scaler: None,
            block_persistence: None,
            storage_config: crate::config::StorageConfig::default(),
            audit_config: crate::config::AuditConfig::default(),
            pks_config: None,
            #[cfg(feature = "distributed")]
            cdc_manager: None,
            #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
            node_auth_config: None,
            rls_mode_explicit: false,
            admin_enabled: false,
        }
    }

    /// 创建持久化数据库 Builder。
    pub fn persistent(path: impl AsRef<Path>) -> Self {
        Self {
            path: Some(path.as_ref().to_path_buf()),
            engine: "pax".to_string(),
            pax_lazy_open: false,
            registry: Arc::new(registry_defaults()),
            registry_explicit: false,
            #[cfg(feature = "distributed")]
            cluster_config: None,
            #[cfg(feature = "distributed")]
            transport: None,
            #[cfg(feature = "distributed")]
            rpc_client: None,
            unified_hooks: true,
            #[cfg(feature = "distributed")]
            shared_wal: None,
            #[cfg(feature = "distributed")]
            stateless_mode: false,
            #[cfg(feature = "distributed")]
            shard_router: None,
            #[cfg(feature = "distributed")]
            compute_node_id: None,
            #[cfg(feature = "distributed")]
            cluster_mode: crate::config::ClusterMode::default(),
            #[cfg(feature = "distributed")]
            auto_split_enabled: false,
            #[cfg(feature = "distributed")]
            auto_split_threshold: 100_000,
            #[cfg(feature = "distributed")]
            auto_scale_enabled: false,
            #[cfg(feature = "distributed")]
            cdc_enabled: false,
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            cxl_pool: None,
            #[cfg(feature = "distributed")]
            compute_cache_capacity: 10_000,
            #[cfg(feature = "distributed")]
            compute_cache_ttl: 30,
            #[cfg(feature = "distributed")]
            compute_local_cache: None,
            #[cfg(feature = "distributed")]
            cluster_scaler: None,
            block_persistence: None,
            storage_config: crate::config::StorageConfig::default(),
            audit_config: crate::config::AuditConfig::default(),
            pks_config: None,
            #[cfg(feature = "distributed")]
            cdc_manager: None,
            #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
            node_auth_config: None,
            rls_mode_explicit: false,
            engine_explicit: false,
            admin_enabled: false,
        }
    }

    /// 启用分布式模式（需 `distributed` feature）
    ///
    /// 传入集群配置后，`build()` 会自动创建 `DistributedRuntime`，
    /// 将存储后端包装为 `RemoteShardBackend`。
    #[cfg(feature = "distributed")]
    pub fn with_cluster_config(mut self, config: crate::distributed::types::ClusterConfig) -> Self {
        self.cluster_config = Some(config);
        self
    }

    /// 显式设置默认行级安全（归属章）模式（构造器模式）。
    ///
    /// 优先于 pks.toml `[security].rls_mode`（build 后者只在未显式调用时生效）。
    /// 嵌入式默认 off；C/S·分布式·云形态由 main.rs 启动时按形态提升为 owner。
    pub fn with_rls_mode(mut self, mode: crate::auth::RlsMode) -> Self {
        crate::auth::set_rls_mode(mode);
        // 标记已显式设置，防止 load_pks_toml_if_needed 的 [security] 段覆盖。
        self.rls_mode_explicit = true;
        self
    }

    /// v1.6 S3：开启 admin 双通道（DSQP `operation: Admin` + MCP `admin` 工具）。
    /// 默认 false（行为变更 #6：MCP admin 工具族默认不可用）。
    pub fn with_admin_enabled(mut self, enabled: bool) -> Self {
        self.admin_enabled = enabled;
        self
    }

    /// 注入审计配置（[audit] 段等价物——builder 路径此前只能经 pks.toml
    /// 文件配置进 audit_config，无 setter）。
    ///
    /// 2026-09-04 补（soak v6 12.3GB 穿预算归因）：retention_days/max_entries
    /// 任一 >0 才启动审计 GC 线程（retention_from_config），默认全 0 = 不限
    /// 累积——嵌入式/测试内存模式长期运行必须显式设上限，否则 __audit_log
    /// 无界增长（probe K 实测 2-4 行/op）。
    /// CR-2026-09-08-P21：注入完整 PksConfig（None = 默认）。
    /// 覆盖 [rate_limit]/[tls]/[audit] 等全部段；with_audit_config 的 audit 段
    /// 优先级更高（后设置者覆盖，见 build 内合并顺序）。
    pub fn with_pks_config(mut self, config: crate::config::PksConfig) -> Self {
        self.pks_config = Some(config);
        self
    }

    pub fn with_audit_config(mut self, config: crate::config::AuditConfig) -> Self {
        self.audit_config = config;
        self
    }

    /// 注入自定义传输层（不指定时：单节点用 Passthrough，多节点用 GrpcTransport）
    #[cfg(feature = "distributed")]
    pub fn with_transport(
        mut self,
        transport: Arc<dyn crate::distributed::transport::ReplicationTransport>,
    ) -> Self {
        self.transport = Some(transport);
        self
    }

    /// 启用统一钩子体系（PksHook / HookRegistry）。
    ///
    /// build() 会构造 `HookRegistry`，把权限/新鲜度/审计/访问记录/热区等横切能力
    /// 注册为 `PksHook`，注入 RemoteShardBackend（③闸门/单节点 after_wal）+
    /// StateMachine（节点前/后）+ LocalSharedWal（after_wal）。
    /// 默认即启用（`unified_hooks = true`）。关闭则 hook_registry = None，
    /// leader_dml 跳过闸门（零开销，适用于嵌入式无 auth 场景）。
    #[cfg(feature = "distributed")]
    pub fn enable_unified_hooks(mut self) -> Self {
        self.unified_hooks = true;
        self
    }

    /// 注入自定义 RPC 客户端（不指定时：单节点用 PassthroughRpc，多节点用 GrpcNodeClient）
    #[cfg(feature = "distributed")]
    pub fn with_rpc_client(
        mut self,
        client: Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
    ) -> Self {
        self.rpc_client = Some(client);
        self
    }

    /// 注入共享 WAL（存储节点 + 计算节点都用，不等于无状态）。
    ///
    /// 语义拆分（2026-08-06）：`with_shared_wal` 只注入共享日志服务，不再自动进
    /// 无状态模式——存储节点也用 SharedWal（Raft 共识）但它有持久化本地存储。
    /// 要进无状态计算节点模式，需显式调 `with_stateless_compute`。
    #[cfg(feature = "distributed")]
    pub fn with_shared_wal(
        mut self,
        wal: Arc<dyn crate::distributed::shared_wal::SharedWal>,
    ) -> Self {
        self.shared_wal = Some(wal);
        self
    }

    /// 查询当前部署模式（供 main.rs 决定是否走计算节点路径）。
    /// 默认 Coupled；从 pks.toml [cluster].mode 加载。
    #[cfg(feature = "distributed")]
    pub fn cluster_mode(&self) -> crate::config::ClusterMode {
        self.cluster_mode
    }

    /// Phase 3: 显式进无状态计算节点模式（存算分离）。
    ///
    /// 传入 RPC 客户端 + 分片路由器后，build() 会：
    /// - 用 EmptyStorageBackend 占位（无本地 PaxTable）
    /// - 组装 RemoteShardBackend 作 PksDb.storage（行级 RPC 转发到存储节点）
    /// - 构造 StatelessComputeNode 存入 PksDb（build 后可 start()）
    /// - 不注入 block_persistence（计算节点无 PaxTable，不 evict 冷块）
    #[cfg(feature = "distributed")]
    pub fn with_stateless_compute(
        mut self,
        rpc: Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
        shard_router: Arc<crate::distributed::shard_router::ShardRouter>,
    ) -> Self {
        self.stateless_mode = true;
        self.rpc_client = Some(rpc);
        // shard_router 复用 transport 字段不合适，单独存
        self.shard_router = Some(shard_router);
        self
    }

    /// Phase 1b: 配置计算节点行缓存容量（仅 stateless_mode 生效）。
    ///
    /// 默认 10000 行。设为 0 禁用行缓存（每次读都走 RPC）。
    #[cfg(feature = "distributed")]
    pub fn with_compute_cache_capacity(mut self, capacity: usize) -> Self {
        self.compute_cache_capacity = capacity;
        self
    }

    /// Phase 1b: 配置计算节点行缓存 TTL（秒，仅 stateless_mode 生效）。
    ///
    /// 默认 30s。idle 超时 = TTL / 3。
    #[cfg(feature = "distributed")]
    pub fn with_compute_cache_ttl(mut self, ttl_secs: u64) -> Self {
        self.compute_cache_ttl = ttl_secs;
        self
    }

    /// Phase 1b: 注入计算节点本地缓存 backend（增量重放 + 热键加速）。
    ///
    /// 传 `None` 或不调用 = 不启用本地缓存（stateless_mode 下每次读走 RPC）。
    /// 典型值：`Arc::new(PaxBackend::memory())` 或 `Arc::new(PaxBackend::new_with_wal(path))`。
    #[cfg(feature = "distributed")]
    pub fn with_compute_local_cache(
        mut self,
        cache: Arc<dyn crate::storage::pks_backend::StorageBackend + Send + Sync>,
    ) -> Self {
        self.compute_local_cache = Some(cache);
        self
    }

    /// Phase 2a: 注入集群扩缩容管理器（用于计算节点自动注册 + 心跳 + 服务发现）。
    #[cfg(feature = "distributed")]
    pub fn with_cluster_scaler(
        mut self,
        scaler: Arc<crate::distributed::scaler::ClusterScaler>,
    ) -> Self {
        self.cluster_scaler = Some(scaler);
        self
    }

    /// Phase 2：注入共享 WAL（计算节点增量重放 + 存储节点 Raft 日志）
    ///
    /// 传入 `CxlMemoryPool` 后，热数据块可提升到 CXL 远程内存。
    /// 需同时启用 `distributed` + `experimental-cxl` feature。
    #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
    pub fn with_cxl_pool(
        mut self,
        pool: Arc<crate::distributed::cxl_memory::CxlMemoryPool>,
    ) -> Self {
        self.cxl_pool = Some(pool);
        self
    }

    /// 注入冷分层持久化后端（覆盖默认 LocalFile）。
    ///
    /// 分布式模式传入 SharedWalBlockPersistence；存算分离计算节点传入 RemoteBlockPersistence；
    /// 对象存储模式由 builder 内部按 `[storage].cold_tier = "object_store"` 自动注入。
    pub fn with_block_persistence(
        mut self,
        persistence: Arc<dyn crate::storage::tiered_store::BlockPersistence + Send + Sync>,
    ) -> Self {
        self.block_persistence = Some(persistence);
        self
    }

    /// 注入 CDC 管理器（用于变更数据捕获）
    ///
    /// 传入 `DistributedCdcManager` 后，可通过 `PksDb.cdc_stream()` 拉取变更流。
    #[cfg(feature = "distributed")]
    pub fn with_cdc_manager(
        mut self,
        manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
    ) -> Self {
        self.cdc_manager = Some(manager);
        self
    }

    /// P3：注入节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
    pub fn with_node_auth(
        mut self,
        config: Arc<crate::distributed::node_auth::NodeAuthConfig>,
    ) -> Self {
        self.node_auth_config = Some(config);
        self
    }

    /// 选择存储引擎。
    ///
    /// 显式选择后 build() 不做默认引擎回退校正（用户对自己选的引擎负责）。
    pub fn with_engine(mut self, engine: impl Into<String>) -> Self {
        self.engine = engine.into();
        self.engine_explicit = true;
        self
    }

    /// plan36 S2：pax 持久化开库走 lazy 模式（`PaxBackend::open_path_lazy`）。
    ///
    /// 数据块不驻留内存（mmap + .pax.idx 按需解压单块），查询期内存界 =
    /// 在飞块 × 分区数，与表规模解耦——SF=3+ 大表基准的入场配置。
    /// 仅 engine=pax + 有 path 时生效，其余组合静默忽略。
    /// idx 缺失的表自动降级 eager 全量加载（引擎内 warn）。
    pub fn with_pax_lazy_open(mut self) -> Self {
        self.pax_lazy_open = true;
        self
    }

    /// 使用已有注册中心。
    pub fn with_registry(mut self, registry: Arc<PluginRegistry>) -> Self {
        self.registry = registry;
        self.registry_explicit = true;
        self
    }

    /// 按 PluginConfig 开关构建注册中心（Plan 6 P6.R20：配置驱动注册）。
    ///
    /// 默认 memory()/persistent() 用 `with_defaults()` 无条件全注册，配置开关失效；
    /// 调用此方法后，仅注册 config 中 enabled=true 的插件，使 `PluginConfig`
    /// 在所有 open_* 入口（不限于 open_with_config）都生效。
    pub fn with_plugin_config(mut self, config: &crate::config::PluginConfig) -> Self {
        self.registry = Arc::new(PluginRegistry::from_config_ext(config));
        self.registry_explicit = true;
        self
    }
}
