//! PKS-DB 启动期 Builder。
//!
//! Builder 统一校验启动所需组件，避免 open_* 分支各自散落初始化逻辑。

use crate::engine::PksDb;
use crate::error::{PksError, PksResult};
use crate::plugin::PluginRegistry;
use crate::storage::pks_backend::StorageBackend;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// PKS-DB 启动期构建器。
pub struct PksDbBuilder {
    path: Option<PathBuf>,
    engine: String,
    registry: Arc<PluginRegistry>,
    /// 用户是否已显式设置 registry（via with_registry / with_plugin_config）。
    /// false → build() 会尝试从数据目录的 pks.toml 加载 PluginConfig 自动注册。
    registry_explicit: bool,
    /// 分布式集群配置（启用时构建 DistributedRuntime）
    #[cfg(feature = "distributed")]
    cluster_config: Option<crate::distributed::types::ClusterConfig>,
    /// 用户注入的传输层（不指定时根据集群规模选择默认值）
    #[cfg(feature = "distributed")]
    transport: Option<Arc<dyn crate::distributed::transport::ReplicationTransport>>,
    /// 用户注入的 RPC 客户端（不指定时根据集群规模选择默认值）
    #[cfg(feature = "distributed")]
    rpc_client: Option<Arc<dyn crate::distributed::remote_backend::NodeRpcClient>>,
    /// 统一钩子体系（PksHook）开关：true 时 build() 构造 `HookRegistry` 注入
    /// RemoteShardBackend + StateMachine + LocalSharedWal。**默认 true**（新体系接管）。
    unified_hooks: bool,
    /// Phase 3: 共享 WAL（None = Phase 1/2 本地 WAL 模式）
    #[cfg(feature = "distributed")]
    shared_wal: Option<Arc<dyn crate::distributed::shared_wal::SharedWal>>,
    /// Phase 3: 无状态计算节点模式（true = 不持有本地 WAL/存储，全部转发）
    #[cfg(feature = "distributed")]
    stateless_mode: bool,
    /// Phase 3: 计算节点的分片路由器（with_stateless_compute 注入）
    #[cfg(feature = "distributed")]
    shard_router: Option<Arc<crate::distributed::shard_router::ShardRouter>>,
    /// Phase 3: 计算节点 ID（with_stateless_compute 可设，默认从 cluster 推导）
    #[cfg(feature = "distributed")]
    compute_node_id: Option<crate::distributed::types::NodeId>,
    /// Phase 3: 集群部署模式（从 pks.toml [cluster].mode 读，决定存算分离角色）
    #[cfg(feature = "distributed")]
    cluster_mode: crate::config::ClusterMode,
    /// D3: 自动分片分裂配置（从 pks.toml [cluster].auto_split / auto_split_threshold 读）
    #[cfg(feature = "distributed")]
    auto_split_enabled: bool,
    #[cfg(feature = "distributed")]
    auto_split_threshold: u64,
    /// D6: 自动负载均衡/扩缩容配置（从 pks.toml [cluster].auto_scale 读）
    #[cfg(feature = "distributed")]
    auto_scale_enabled: bool,
    /// D9: CDC 变更数据捕获开关（从 pks.toml [cluster].cdc_enabled 读）
    #[cfg(feature = "distributed")]
    cdc_enabled: bool,
    /// Phase 4: CXL 内存池（None = 未启用 CXL）
    #[cfg(feature = "distributed")]
    cxl_pool: Option<Arc<crate::distributed::cxl_memory::CxlMemoryPool>>,
    /// Phase 1b: 计算节点行缓存容量（0 = 禁用，默认 10000）
    #[cfg(feature = "distributed")]
    compute_cache_capacity: usize,
    /// Phase 1b: 计算节点行缓存 TTL（秒，默认 30）
    #[cfg(feature = "distributed")]
    compute_cache_ttl: u64,
    /// Phase 1b: 计算节点本地缓存 backend（None = 不启用，用 EmptyStorageBackend 占位）
    #[cfg(feature = "distributed")]
    compute_local_cache: Option<Arc<dyn crate::storage::pks_backend::StorageBackend + Send + Sync>>,
    /// Phase 2a: 集群扩缩容管理器（None = 不启用自动注册/心跳）
    #[cfg(feature = "distributed")]
    cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    /// 冷分层持久化后端（LocalFile / ObjectStore / SharedWal / Remote）
    ///
    /// 默认：本地有 path 时自动用 LocalFileBlockPersistence（消除原 None 死路径）。
    /// 分布式模式下由 with_block_persistence 注入 SharedWalBlockPersistence。
    block_persistence:
        Option<Arc<dyn crate::storage::tiered_store::BlockPersistence + Send + Sync>>,
    /// `[storage]` 段配置（冷层后端选择），从 pks.toml 加载
    storage_config: crate::config::StorageConfig,
    /// CDC 变更数据捕获管理器
    #[cfg(feature = "distributed")]
    cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    /// P3：节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
    node_auth_config: Option<Arc<crate::distributed::node_auth::NodeAuthConfig>>,
}

impl PksDbBuilder {
    /// 创建内存数据库 Builder。
    pub fn memory() -> Self {
        Self {
            path: None,
            engine: "bitcask".to_string(),
            registry: Arc::new(PluginRegistry::with_defaults()),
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
            #[cfg(feature = "distributed")]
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
            #[cfg(feature = "distributed")]
            cdc_manager: None,
            #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
            node_auth_config: None,
        }
    }

    /// 创建持久化数据库 Builder。
    pub fn persistent(path: impl AsRef<Path>) -> Self {
        Self {
            path: Some(path.as_ref().to_path_buf()),
            engine: "bitcask".to_string(),
            registry: Arc::new(PluginRegistry::with_defaults()),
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
            #[cfg(feature = "distributed")]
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
            #[cfg(feature = "distributed")]
            cdc_manager: None,
            #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
            node_auth_config: None,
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
    pub fn with_engine(mut self, engine: impl Into<String>) -> Self {
        self.engine = engine.into();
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
        self.registry = Arc::new(PluginRegistry::from_config(config));
        self.registry_explicit = true;
        self
    }

    /// 构建 PksDb。
    pub fn build(mut self) -> PksResult<PksDb> {
        // A-82-6: 若用户未显式设置 registry，尝试从数据目录的 pks.toml 加载 PluginConfig。
        // 同时（G1）解析 `[cluster]` 段：启用则注入 ClusterConfig，进入分布式路径。
        self.load_pks_toml_if_needed();
        // Phase 3: 存算分离模式下使用空存储后端（所有读写通过 RemoteShardBackend 转发）
        #[cfg(feature = "distributed")]
        let local_storage: Arc<dyn StorageBackend> = if self.stateless_mode {
            Arc::new(crate::distributed::stateless_compute::EmptyStorageBackend)
        } else {
            self.create_storage()?
        };
        #[cfg(not(feature = "distributed"))]
        let local_storage = self.create_storage()?;

        // 冷层持久化后端注入。无 stateless（存算分离计算节点无本地存储）时：
        //   - 用户显式 with_block_persistence → 用之（分布式 SharedWal / 对象存储等）
        //   - 否则按 [storage].cold_tier 配置自动选择默认
        //   - 都未指定且本地有 path → LocalFileBlockPersistence（消除原 None 死路径）
        #[cfg(feature = "distributed")]
        let is_stateless = self.stateless_mode;
        #[cfg(not(feature = "distributed"))]
        let is_stateless = false;

        self.setup_block_persistence(is_stateless)?;

        self.inject_persistence_into_pax(&local_storage);

        // Phase 4: CXL 内存池化（包装存储后端）
        #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
        let local_storage: Arc<dyn StorageBackend> = if let Some(ref pool) = self.cxl_pool {
            Arc::new(crate::distributed::cxl_memory::RemoteMemoryBackend::new(
                local_storage,
                Arc::clone(pool),
            ))
        } else {
            local_storage
        };

        // 审计管理器：builder 创建（降级模式），传入 from_components attach storage，
        // 再从 db.executor 取回已 attach 的实例注入 hook_manager，解决构造顺序问题。
        // 必须在分布式 if-let 之前声明，供后续 from_components 与统一钩子 registry 共用。
        let audit_manager = Arc::new(crate::protocol::audit_log::AuditLogManager::new());

        // ─── P0-4: 分布式模式接入 ──────────────────────────────────────────
        //
        // 层次关系（关键，避免死循环）：
        //   PksDb.storage = RemoteShardBackend
        //     ├─ local = 原始 storage（PaxBackend/BitcaskBackend）
        //     ├─ hook  → coordinator → state_machine.apply → 原始 storage
        //     └─ rpc   → 跨节点转发（Phase 1: PassthroughRpc）
        //
        // 用户 DML: RemoteShardBackend.insert_binary() → hook → coordinator → state_machine → 原始 storage
        // 用户读: RemoteShardBackend.get() → 原始 storage（读不需要复制）
        #[cfg(feature = "distributed")]
        let mut cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>> = None;
        #[cfg(feature = "distributed")]
        let (runtime_opt, wrapped_storage): (
            Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
            Arc<dyn StorageBackend>,
        ) = if let Some(cluster_config) = self.cluster_config.take() {
            self.build_distributed_runtime(cluster_config, &local_storage, &mut cluster_scaler)?
        } else {
            (None, local_storage)
        };

        #[cfg(not(feature = "distributed"))]
        let wrapped_storage: Arc<dyn StorageBackend> = local_storage;

        // Phase 3: 无状态计算节点模式 → 构造 StatelessComputeNode，其 storage_backend() 作 PksDb.storage
        #[cfg(feature = "distributed")]
        let compute_node: Option<
            Arc<crate::distributed::stateless_compute::StatelessComputeNode>,
        > = if self.stateless_mode {
            // 用 StatelessComputeNode 的 storage_backend()（RemoteShardBackend）覆盖 local_storage
            let node = self.build_compute_node();
            if node.is_some() {
                let _ = local_storage; // 原 EmptyStorageBackend 已在 node 内部重建
            }
            node
        } else {
            None
        };

        // stateless 模式：storage 取自 StatelessComputeNode.storage_backend()
        #[cfg(feature = "distributed")]
        let final_storage: Arc<dyn StorageBackend> = if let Some(ref cn) = compute_node {
            cn.storage_backend()
        } else {
            wrapped_storage
        };
        #[cfg(not(feature = "distributed"))]
        let final_storage = wrapped_storage;

        // P3-4：创建共享 RoleRegistry（executor 的 RbacAuthorizer + state_machine 的 acl_change_hook 共用）
        #[cfg(feature = "distributed")]
        let role_registry = Arc::new(crate::auth::RoleRegistry::default());

        // 统一钩子体系：enable_unified_hooks 时构造 HookRegistry（入口层共享实例）。
        // 传给 from_components 存入 PksDb.hook_registry，供 HTTP/mcp（访问记录②）和
        // 分布式层（③闸门/④WAL/节点）共同触发。
        let hook_registry: Option<Arc<crate::hooks::HookRegistry>> = if self.unified_hooks {
            self.build_hook_registry(&audit_manager, &final_storage)
        } else {
            None
        };

        #[cfg(feature = "distributed")]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            self.shared_wal,
            self.cxl_pool,
            self.cdc_manager,
            cluster_scaler,
            compute_node,
            Some(Arc::clone(&role_registry)),
            hook_registry,
        )?;
        #[cfg(not(feature = "distributed"))]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            None,
            None,
        )?;

        #[cfg(feature = "distributed")]
        Self::wire_distributed_post_build(&mut db, runtime_opt, &role_registry)?;

        Ok(db)
    }

    /// build 辅助：把已注入的 block_persistence 接线到 PaxBackend（含补注入已存在表 + 冷块 GC）。
    fn inject_persistence_into_pax(&self, local_storage: &Arc<dyn StorageBackend>) {
        let Some(ref persistence) = self.block_persistence else {
            return;
        };
        let Some(pax_backend) = local_storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        else {
            return;
        };
        pax_backend.inject_block_persistence(Arc::clone(persistence));
        // 修复时序问题：open_path() 可能在 inject_block_persistence() 之前加载表，
        // 因此需要在此补注入所有已存在的表。
        pax_backend.inject_block_persistence_to_tables();

        // 冷块 GC：按 TieredConfig 自动启动后台清理线程
        let cfg = pax_backend.tiered_config();
        if cfg.cold_gc_enabled {
            let interval = std::time::Duration::from_secs(cfg.cold_gc_interval_secs);
            let retention = std::time::Duration::from_secs(cfg.cold_retention_days * 86400);
            pax_backend.start_cold_gc(Arc::clone(local_storage), interval, retention);
        }
    }

    /// build 辅助：from_components 后的分布式层后置接线（注入 runtime/钩子 registry/CDC/RoleRegistry）。
    #[cfg(feature = "distributed")]
    fn wire_distributed_post_build(
        db: &mut PksDb,
        runtime_opt: Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
        role_registry: &Arc<crate::auth::RoleRegistry>,
    ) -> PksResult<()> {
        // 旧请求层 HookManager 已删除；审计钩子现由 hook_registry 内的
        // AuditLeaderHook/AuditNodeHook 直接持有 AuditLogManagerLogger（包装同一
        // audit_manager，from_components 内 attach storage 后即可写表），无需二次注入。
        db.distributed = runtime_opt;

        // ─── 统一钩子体系：把 PksDb.hook_registry 注入分布式层 ───────────────
        // registry 已在 from_components 前构造并存入 PksDb（入口层共享实例）。
        // 这里把它注入 StateMachine（节点前/后挂载点）和 LocalSharedWal（after_wal）。
        if let (Some(reg), Some(rt)) = (&db.hook_registry, &db.distributed) {
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_apply_hook_registry(Arc::clone(reg));
            }
        }

        // ─── D9：CDC 接线——observer 注入 + peer observer 注册 ──────────────
        // 1. 把 executor 的 ObserverSystem 注入 cdc_manager（create_stream 读非空流 + CdcHook dispatch 目标）
        // 2. wire_cdc_peer_observers：原死代码（全仓库无调用方）→ build 后接线（peer observer 注册）
        if let Some(ref cdc) = db.cdc_manager {
            cdc.set_local_observer(Arc::clone(&db.executor.observers));
            if let Err(e) = db.wire_cdc_peer_observers() {
                tracing::warn!(error = %e, "D9: wire_cdc_peer_observers 接线失败（非致命）");
            }
        }

        // P3-4：把共享 RoleRegistry 注入 state_machine（ACL 变更经 Raft apply 后即时生效）
        if let Some(ref rt) = db.distributed {
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_role_registry(Arc::clone(role_registry));
            }
        }
        Ok(())
    }

    /// build 辅助：构造无状态计算节点（stateless 模式）。
    /// 缺 rpc/shard_router 时记 warn 并返回 None（回退非计算节点模式）。
    #[cfg(feature = "distributed")]
    fn build_compute_node(
        &mut self,
    ) -> Option<Arc<crate::distributed::stateless_compute::StatelessComputeNode>> {
        let (rpc, router) = match (self.rpc_client.take(), self.shard_router.take()) {
            (Some(rpc), Some(router)) => (rpc, router),
            _ => {
                tracing::warn!("stateless_mode=true 但未提供 rpc/shard_router，回退非计算节点模式");
                return None;
            }
        };
        let node_id = self.compute_node_id.unwrap_or_else(|| {
            self.cluster_config
                .as_ref()
                .map(|c| c.local_id)
                .unwrap_or(crate::distributed::types::NodeId(1))
        });
        // 计算节点用 SharedWal（如注入）做增量重放预热；无 SharedWal 时用本地 PalfWal 占位
        let wal = self.shared_wal.take().unwrap_or_else(|| {
            Arc::new(crate::distributed::shared_wal::PalfWal::new(
                node_id.0 as u32,
                true,
            ))
        });
        let mut node = crate::distributed::stateless_compute::StatelessComputeNode::new(
            node_id, wal, rpc, router,
        );
        // Phase 1b: 按 builder 配置注入 ComputeNodeCache（capacity=0 时禁用）
        if self.compute_cache_capacity > 0 {
            node =
                node.with_compute_cache(crate::distributed::compute_cache::ComputeNodeCache::new(
                    self.compute_cache_capacity as u64,
                    self.compute_cache_ttl,
                ));
        }
        // Phase 1b: 注入本地缓存（如有）
        if let Some(ref cache) = self.compute_local_cache {
            node = node.with_local_cache(cache.clone());
        }
        // Phase 2a: 注入 ClusterScaler（如有）
        if let Some(ref scaler) = self.cluster_scaler {
            node = node.with_cluster_scaler(scaler.clone());
        }
        // 覆盖：stateless 模式下 wrapped_storage 应来自 compute_node
        Some(Arc::new(node))
    }

    /// build 辅助：构造统一钩子 registry（前置链：权限→新鲜度→审计→访问记录；附热区/值审计/CDC）。
    /// distributed 关闭时适配器模块不编译，返回 None。
    fn build_hook_registry(
        &self,
        audit_manager: &Arc<crate::protocol::audit_log::AuditLogManager>,
        final_storage: &Arc<dyn StorageBackend>,
    ) -> Option<Arc<crate::hooks::HookRegistry>> {
        // distributed 关闭时适配器模块不编译（adapters.rs 依赖 distributed::types::AckLevel
        // 和 distributed::wal_hook::WalReplicationHook），钩子注册跳过。
        #[cfg(not(feature = "distributed"))]
        {
            // 避免 unused 警告（参数仅在 distributed 路径引用）
            let _ = (audit_manager, final_storage);
            None
        }
        #[cfg(feature = "distributed")]
        {
            use crate::auth::{AuditLogManagerLogger, DenyAllAuthorizer, WriteLogger};
            use crate::hooks::adapters::{
                AccessLogHook, AuditLeaderHook, AuditNodeHook, AuthzHook, FreshnessHook,
            };
            let attached = audit_manager.clone();
            let logger: Arc<dyn WriteLogger> =
                Arc::new(AuditLogManagerLogger::new(attached.clone()));
            // 前置链顺序：权限（拒绝未授权）→ 新鲜度（SM9 会话敏感操作窗口）。
            //   权限拒绝比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
            //   DenyAllAuthorizer 作为安全默认（fail-closed），生产环境应通过 builder 注入 RbacAuthorizer。
            //   FreshnessHook 无 task-local AuthSnapshot 时直接放行（API Key/嵌入式）。
            let mut reg = crate::hooks::HookRegistry::new()
                .with(Arc::new(AuthzHook::new(Arc::new(DenyAllAuthorizer))))
                .with(Arc::new(FreshnessHook::new()))
                .with(Arc::new(AuditLeaderHook::new(vec![Arc::clone(&logger)])))
                .with(Arc::new(AuditNodeHook::new(vec![Arc::clone(&logger)])))
                .with(Arc::new(AccessLogHook::new(attached.clone())));
            reg = self.inject_value_hot_hooks(reg, &attached, final_storage);
            // D9: CDC 钩子——cdc_enabled 时注册，复用 capture_old_new 投递真实 after 载荷。
            // 统一走 PksHook 管道，替代原 WAL 转换旁路（after 恒空的问题）。
            if let Some(ref cdc) = self.cdc_manager {
                use crate::hooks::adapters::CdcHook;
                reg = reg.with(Arc::new(CdcHook::new(
                    Arc::clone(cdc),
                    Arc::clone(final_storage),
                )));
            }
            Some(Arc::new(reg))
        }
    }

    /// build_hook_registry 辅助：注入热区 + 值审计钩子（crypto-gm 与否顺序略异，原行为保持）。
    #[cfg(feature = "distributed")]
    fn inject_value_hot_hooks(
        &self,
        mut reg: crate::hooks::HookRegistry,
        attached: &Arc<crate::protocol::audit_log::AuditLogManager>,
        final_storage: &Arc<dyn StorageBackend>,
    ) -> crate::hooks::HookRegistry {
        // 热区注册钩子：从 PaxBackend 取 shared_hot_region 句柄（非 PaxBackend 跳过）
        #[cfg(feature = "crypto-gm")]
        {
            if let Some(pax) = final_storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
            {
                use crate::hooks::adapters::HotRegionHook;
                reg = reg.with(Arc::new(HotRegionHook::new(pax.shared_hot_region())));
            }
            use crate::hooks::adapters::AuditValueHook;
            reg = reg.with(Arc::new(AuditValueHook::new(
                attached.clone(),
                Arc::clone(final_storage),
            )));
        }
        #[cfg(not(feature = "crypto-gm"))]
        {
            use crate::hooks::adapters::AuditValueHook;
            reg = reg.with(Arc::new(AuditValueHook::new(
                attached.clone(),
                Arc::clone(final_storage),
            )));
            if let Some(pax) = final_storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
            {
                use crate::hooks::adapters::HotRegionHook;
                reg = reg.with(Arc::new(HotRegionHook::new(pax.shared_hot_region())));
            }
        }
        reg
    }

    /// build 辅助：若用户未显式设置 registry，从数据目录的 pks.toml 加载 PluginConfig +
    /// [cluster]/[storage] 段（G1 集群注入、Phase 3 部署模式、D3/D6/D9 开关捕获）。
    fn load_pks_toml_if_needed(&mut self) {
        if self.registry_explicit {
            return;
        }
        let Some(ref path) = self.path else { return };
        let cfg_path = path.join("pks.toml");
        if !cfg_path.exists() {
            return;
        }
        match crate::config::PksConfig::load(&cfg_path) {
            Ok(config) => {
                self.registry = Arc::new(PluginRegistry::from_config(&config.plugins));
                // 冷层后端配置（[storage] 段，所有 feature 下生效）
                self.storage_config = config.storage.clone();
                #[cfg(feature = "distributed")]
                self.apply_cluster_section(&config.cluster);
            }
            Err(e) => {
                tracing::warn!(
                    config_path = %cfg_path.display(),
                    error = %e,
                    "加载 pks.toml 配置失败，使用默认插件注册"
                );
            }
        }
    }

    /// build 辅助：应用 pks.toml [cluster] 段（仅 distributed feature 下生效）。
    /// 🟠-2（审计批次 03）：节点地址解析失败不再静默跳过——记 error 日志，不注入残缺拓扑。
    #[cfg(feature = "distributed")]
    fn apply_cluster_section(&mut self, cluster: &crate::config::ClusterConfigSection) {
        if self.cluster_config.is_none() {
            match cluster.to_cluster_config() {
                Ok(Some(cluster)) => {
                    tracing::info!(
                        local_id = cluster.local_id.0,
                        node_count = cluster.node_count(),
                        "从 pks.toml [cluster] 段加载集群配置"
                    );
                    self.cluster_config = Some(cluster);
                }
                Ok(None) => {
                    // 集群未启用或退化为单节点，正常路径
                }
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        "pks.toml [cluster] 段解析失败，集群配置未注入。\
                         请修正节点地址配置后重启"
                    );
                }
            }
        }
        // Phase 3: 捕获部署模式（coupled / disaggregated）
        self.cluster_mode = cluster.mode;
        // D3: 捕获自动分片分裂配置
        self.auto_split_enabled = cluster.auto_split;
        self.auto_split_threshold = cluster.auto_split_threshold;
        // D6: 捕获自动负载均衡配置
        self.auto_scale_enabled = cluster.auto_scale;
        // D9: 捕获 CDC 开关
        self.cdc_enabled = cluster.cdc_enabled;
    }

    /// build 辅助：冷层持久化后端选择（按 [storage].cold_tier + path 自动决定）。
    fn setup_block_persistence(&mut self, is_stateless: bool) -> PksResult<()> {
        if is_stateless || self.block_persistence.is_some() {
            return Ok(());
        }
        use crate::config::ColdTierBackend as Ctb;
        self.block_persistence = match self.storage_config.cold_tier {
            // 用户显式指定对象存储
            Ctb::ObjectStore => {
                #[cfg(feature = "object-store")]
                {
                    Some(Arc::new(
                        crate::storage::tiered_store::backends::ObjectStoreBlockPersistence::from_config(
                            &self.storage_config.object_store,
                        )
                        .map_err(|e| PksError::ConfigError(e))?,
                    ))
                }
                #[cfg(not(feature = "object-store"))]
                {
                    return Err(PksError::ConfigError(
                        "[storage].cold_tier = \"object_store\" 需启用 object-store feature".into(),
                    ));
                }
            }
            // SharedWal / Rpc 由分布式代码路径用 with_block_persistence 显式注入；
            // 若走到这里说明未注入，保持 None（分布式接线由下游 runtime 负责）。
            Ctb::SharedWal | Ctb::Rpc => None,
            // 默认：本地有 path → LocalFile；纯内存无 path → None
            Ctb::LocalFile => {
                if let Some(ref path) = self.path {
                    match crate::storage::tiered_store::backends::LocalFileBlockPersistence::new(
                        path.join("cold"),
                    ) {
                        Ok(p) => Some(p.into_arc()),
                        Err(e) => {
                            tracing::warn!(error = %e, "创建 LocalFileBlockPersistence 失败，冷层回退 None");
                            None
                        }
                    }
                } else {
                    None
                }
            }
        };
        Ok(())
    }

    /// build 辅助：分布式运行时接线（transport/runtime/2PC/RemoteShardBackend 全构造）。
    /// 层次关系：PksDb.storage = RemoteShardBackend
    ///   ├─ local = 原始 storage（PaxBackend/BitcaskBackend）
    ///   ├─ hook → coordinator → state_machine.apply → 原始 storage
    ///   └─ rpc → 跨节点转发
    #[cfg(feature = "distributed")]
    fn build_distributed_runtime(
        &mut self,
        cluster_config: crate::distributed::types::ClusterConfig,
        local_storage: &Arc<dyn StorageBackend>,
        cluster_scaler: &mut Option<Arc<crate::distributed::scaler::ClusterScaler>>,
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
            tracing::info!("D9: cdc_enabled=true，已自动构造 DistributedCdcManager");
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

        // 5. 用 RemoteShardBackend 包装原始 storage（单节点跳过 2PC；多节点注入路由 + 2PC）
        let remote_backend = self.build_remote_backend(
            cluster_config,
            local_storage,
            &rpc,
            hook,
            &runtime.read_decider,
            local_id,
            is_single,
        )?;

        tracing::info!(
            %local_id,
            node_count,
            single_node = is_single,
            "分布式运行时已启用，storage 已包装为 RemoteShardBackend"
        );

        // 集群级 split 协调：从 shard_map.json 恢复（审查 #2）。
        // shard_config_hook 在 runtime build() 内部注册（sm 还是具体类型时）。
        runtime.load_shard_map_snapshot();

        Ok((Some(Arc::new(runtime)), remote_backend))
    }

    /// build_distributed_runtime 辅助：选择传输层（用户注入 > 单节点 Passthrough > 多节点 gRPC）。
    #[cfg(feature = "distributed")]
    fn build_transport(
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
    fn build_rt_builder(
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
    fn inject_default_shard_router(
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
    fn build_rpc_client(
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
    fn build_cluster_scaler(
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
            tracing::info!(local_id = ?cluster_config.local_id, "D6: auto_scale=true，ClusterScaler 已构造并注册节点");
        }
        scaler
    }

    /// build_distributed_runtime 辅助：用 RemoteShardBackend 包装原始 storage。
    /// 单节点跳过 2PC；多节点构造 ShardRouter + TwoPhaseCoordinator 注入分片路由 + 跨分片 2PC。
    #[cfg(feature = "distributed")]
    fn build_remote_backend(
        &self,
        cluster_config: crate::distributed::types::ClusterConfig,
        local_storage: &Arc<dyn StorageBackend>,
        rpc: &Arc<dyn crate::distributed::remote_backend::NodeRpcClient>,
        hook: Arc<dyn crate::distributed::wal_hook::WalReplicationHook>,
        read_decider: &Arc<crate::distributed::leader_lease::FollowerReadDecider>,
        local_id: crate::distributed::types::NodeId,
        is_single: bool,
    ) -> PksResult<Arc<dyn StorageBackend>> {
        if is_single {
            let backend = crate::distributed::remote_backend::RemoteShardBackend::new(
                Arc::clone(local_storage),
                cluster_config,
                hook,
                Arc::clone(rpc),
            )
            .with_read_decider(Arc::clone(read_decider));
            return Ok(Arc::new(backend) as Arc<dyn StorageBackend>);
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
                tracing::warn!(error = %e, path = ?commit_log_path, "打开 2PC CommitLog 失败，跨分片事务将无法持久化");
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

        let backend = crate::distributed::remote_backend::RemoteShardBackend::new(
            Arc::clone(local_storage),
            cluster_config,
            hook,
            Arc::clone(rpc),
        )
        .with_read_decider(Arc::clone(read_decider))
        .with_shard_router(shard_router)
        .with_two_phase(two_phase);
        Ok(Arc::new(backend) as Arc<dyn StorageBackend>)
    }

    fn create_storage(&self) -> PksResult<Arc<dyn StorageBackend>> {
        match &self.path {
            Some(path) => self
                .registry
                .create_persistent_backend_by(&self.engine, path),
            None => self.registry.create_memory_backend_by(&self.engine),
        }
        .map_err(|e| PksError::PluginError(e.to_string()))
    }
}
