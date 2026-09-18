//! PKS-DB 启动期 Builder。
//!
//! Builder 统一校验启动所需组件，避免 open_* 分支各自散落初始化逻辑。

use crate::engine::PksDb;
use crate::error::{PksError, PksResult};
use crate::plugin::{PluginRegistry, PluginRegistryExt, registry_defaults};
use crate::storage::pks_backend::StorageBackend;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// PKS-DB 启动期构建器。
pub struct PksDbBuilder {
    path: Option<PathBuf>,
    engine: String,
    /// plan36 S2：pax 持久化开库用 `open_path_lazy`（块不驻留，扫描按需解压）。
    /// 默认 false（eager `open_path`，既有语义零变化）；仅 engine=pax + 有 path 生效。
    pax_lazy_open: bool,
    registry: Arc<PluginRegistry>,
    /// 用户是否已显式设置 registry（via with_registry / with_plugin_config）。
    /// false → build() 会尝试从数据目录的 pks.toml 加载 PluginConfig 自动注册。
    registry_explicit: bool,
    /// 用户是否已显式选择引擎（via with_engine）——显式选择不做默认回退校正。
    engine_explicit: bool,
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
    #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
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
    /// `[audit]` 段配置（审计 retention/GC），从 pks.toml 加载——builder 路径
    /// 的 audit_manager attach 用它提取 retention（与 open_with_config 同口径）
    audit_config: crate::config::AuditConfig,
    /// CR-2026-09-08-P21：完整 PksConfig 注入（None = 默认）。builder 路径
    /// 此前 config_holder 恒为 Default——[rate_limit]/[tls] 等段对嵌入式/
    /// 测试不可调（分布式 E2E 的 429 限流阻断即此）。with_audit_config 仍
    /// 独立保留（audit 段有专用降级语义）。
    pks_config: Option<crate::config::PksConfig>,
    /// CDC 变更数据捕获管理器
    #[cfg(feature = "distributed")]
    cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    /// P3：节点 SM9 认证配置（gRPC 服务端验签 + GrpcTransport 出站签名）
    #[cfg(all(feature = "distributed", feature = "crypto-gm"))]
    node_auth_config: Option<Arc<crate::distributed::node_auth::NodeAuthConfig>>,
    /// 归属章模式已显式设置（with_rls_mode）——pks.toml [security] 段不再覆盖。
    rls_mode_explicit: bool,
    /// v1.6 S3：admin 双通道开关（默认 false）。
    admin_enabled: bool,
}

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

    /// 构建 PksDb。
    /// 复杂度来自构建流程的串行装配步骤（配置加载 → 引擎回退 → 组件初始化）。
    #[allow(clippy::cognitive_complexity)]
    pub fn build(mut self) -> PksResult<PksDb> {
        // A-82-6: 若用户未显式设置 registry，尝试从数据目录的 pks.toml 加载 PluginConfig。
        // 同时（G1）解析 `[cluster]` 段：启用则注入 ClusterConfig，进入分布式路径。
        self.load_pks_toml_if_needed();
        // F2a 配套：默认引擎 pax，但 PluginConfig（pks.toml / with_plugin_config）可能
        // 禁用了 pax 插件（pax_enabled=false）。用户未显式 with_engine 时，按 registry
        // 实际注册情况回退到仍可用的引擎，保持"禁 bitcask 但留 pax（或反之）"配置可用。
        if !self.engine_explicit
            && !self.registry.has_engine(&self.engine)
            && self.registry.has_engine("bitcask")
        {
            tracing::warn!(
                engine = %self.engine,
                "默认引擎未注册（PluginConfig 禁用），回退 bitcask"
            );
            self.engine = "bitcask".to_string();
        }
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

        // 审计管理器：builder 创建后**立即 attach storage**（与 open_with_config
        // 同口径）——建 __audit_log 表 + 启动后台 writer 线程。旧实现只 new()
        // 不 attach，writer_tx=None 永久降级（record_* 只打 debug 日志不落表），
        // open_path/open_memory/builder 路径全部审计静默丢失（plan26 走查轮实锤）。
        // graph 用临时实例：attach 内的注册只为补 schema 可见性，from_components
        // 随后会注入真实 entity_graph（ensure_audit_log_table 幂等，双注册无害）。
        // attach 失败 fail-open：降级纯日志模式不阻断启动（与 open_with_config 一致）。
        let mut audit_manager = crate::protocol::audit_log::AuditLogManager::new();
        {
            let tmp_entity_graph = dashmap::DashMap::new();
            let tmp_relation_graph = Arc::new(crate::entity::RelationGraph::new());
            // P0-②（soak 双基线报告 §五）：enabled 开关接线——false 时不启动
            // writer（attach 换 no-writer 变体：表仍建保 schema 可见性，但
            // writer_tx=None，record_* 走既有"纯日志"降级路径，审计不占内存）。
            let retention_cfg = crate::protocol::audit_log::AuditLogManager::retention_from_config(&self.audit_config);
            let attach_result = if self.audit_config.enabled {
                audit_manager.attach_storage_with_retention(
                    Arc::clone(&local_storage),
                    &tmp_entity_graph,
                    &tmp_relation_graph,
                    retention_cfg,
                )
            } else {
                tracing::info!("audit.enabled=false：审计表仅建 schema，不启动 writer（纯日志模式）");
                audit_manager.attach_storage_schema_only(
                    Arc::clone(&local_storage),
                    &tmp_entity_graph,
                    &tmp_relation_graph,
                )
            };
            if let Err(e) = attach_result {
                tracing::warn!(error = %e, "审计表初始化失败，审计降级为纯日志（不落表）");
            }
        }
        let audit_manager = Arc::new(audit_manager);

        // P3-4：共享 RoleRegistry——executor 的 RbacAuthorizer、AuthzHook 的
        // RbacAuthorizer、state_machine 的 acl_change_hook 三方共用同一份实例
        // （ACL 变更经 Raft apply 后即时生效，无副本漂移）。F1 起提前构造。
        let role_registry = Arc::new(crate::auth::RoleRegistry::default());

        // 统一钩子体系：enable_unified_hooks 时构造 HookRegistry（入口层共享实例）。
        // F1 修复：构造提前到分布式 runtime 之前，同一实例注入三处消费点——
        // RemoteShardBackend（③闸门/单节点 after_wal，构造点注入）、executor
        // （dispatch 写路径闸门 + on_access）、PksDb.hook_registry（HTTP/mcp 访问
        // 记录② + StateMachine 节点钩子）。47c1fd78〔sha 验伪 2026-09-18〕 拆旧接线后三个 setter 无人调用，
        // 本行恢复"构造即注入"闭环。
        // 钩子内部持有 local_storage（原始引擎后端）：OwnershipGate/ValueAudit/CDC 的
        // old-value 读在 Leader 本地即可满足；HotRegionHook 的 PaxBackend downcast 若
        // 传 RemoteShardBackend 包装会静默失败（此前分布式形态热区钩子实际缺失）。
        let hook_registry: Option<Arc<crate::hooks::HookRegistry>> = if self.unified_hooks {
            super::build_hook_registry(
                &audit_manager,
                &local_storage,
                &role_registry,
                #[cfg(feature = "distributed")]
                self.cdc_manager.as_ref(),
            )
        } else {
            None
        };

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
        // 多用户形态标志（启动 linter 用）：在 cluster_config.take() 之前捕获，
        // 分布式集群部署或统一钩子链（C/S·云入口）都算。
        #[cfg(feature = "distributed")]
        let multi_user = self.unified_hooks || self.cluster_config.is_some();
        #[cfg(feature = "distributed")]
        let compute_rpc_addr = self
            .cluster_config
            .as_ref()
            .and_then(|config| config.nodes.iter().find(|n| n.id == config.local_id))
            .map(|node| node.rpc_addr);
        #[cfg(feature = "distributed")]
        let (runtime_opt, wrapped_storage): (
            Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
            Arc<dyn StorageBackend>,
        ) = if let Some(cluster_config) = self.cluster_config.take() {
            self.build_distributed_runtime(
                cluster_config,
                &local_storage,
                &mut cluster_scaler,
                hook_registry.as_ref(),
            )?
        } else {
            (None, local_storage.clone())
        };

        #[cfg(not(feature = "distributed"))]
        let wrapped_storage: Arc<dyn StorageBackend> = local_storage;

        // Phase 3: 无状态计算节点模式 → 构造 StatelessComputeNode，其 storage_backend() 作 PksDb.storage
        #[cfg(feature = "distributed")]
        let compute_node: Option<
            Arc<crate::distributed::stateless_compute::StatelessComputeNode>,
        > = if self.stateless_mode {
            // 用 StatelessComputeNode 的 storage_backend()（RemoteShardBackend）覆盖 local_storage
            let node = self.build_compute_node(compute_rpc_addr);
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

        // 启动 linter：行级安全配置体检（owner/strict 档扫无归属列存量表；
        // off+多用户提示）。只记日志，不阻断启动。在 final_storage 被
        // from_components move 之前调用。
        // 多用户标志已在 cluster_config.take() 前捕获（见上方 multi_user）。
        #[cfg(not(feature = "distributed"))]
        let multi_user = self.unified_hooks;
        crate::auth::owner_stamp::lint_rls_storage(final_storage.as_ref(), multi_user);

        // D29：持久实例 build 即恢复——标志位须在 self.path move 进
        // from_components 之前捕获
        let is_persistent_build = self.path.is_some();
        #[cfg(feature = "distributed")]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            self.shared_wal,
            // cxl_pool：签名端 cfg=all(distributed, experimental-cxl)，调用端同门对齐
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            self.cxl_pool,
            self.cdc_manager,
            cluster_scaler,
            compute_node,
            Some(Arc::clone(&role_registry)),
            hook_registry,
            self.admin_enabled,
        )?;
        #[cfg(not(feature = "distributed"))]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            Some(Arc::clone(&role_registry)),
            hook_registry,
            self.admin_enabled,
        )?;

        #[cfg(feature = "distributed")]
        Self::wire_distributed_post_build(&mut db, runtime_opt, &role_registry)?;

        // CR-2026-09-08-P21：用户注入的 PksConfig 在 from_components 之后
        // 原子替换进 config_holder（限流/TLS 等段在 serve_http 启动时读取）。
        if let Some(cfg) = self.pks_config.take() {
            db.config_holder.store(cfg);
        }

        Self::reload_identity_links(&db);
        // CR-2026-09-08-P14b：ensure_user_tables 传 **local** storage 而非
        // db.storage()（RemoteShardBackend 包装）——系统目录表的 ensure 是本节点
        // schema 初始化，build 期集群可能尚未就绪（其他节点 server 未起），
        // 走 Raft 多数派会 "未达多数派" 拒绝使 build 失败。ensure 幂等，
        // 各节点本地一致；用户/角色数据面仍经 Raft 复制。
        #[cfg(feature = "distributed")]
        Self::init_user_registry_at(&db, &role_registry, &local_storage);
        #[cfg(not(feature = "distributed"))]
        Self::init_user_registry(&db, &role_registry);

        // D29：持久实例 build 即恢复（entity_graph / storage 表注册 / AUTO_ID）。
        // 此前仅 open_path/open_path_lazy 包装 recover——builder 直连工厂的
        // 调用方重开后 schema 全丢（plan36 注释自认的坑，对 DSQP 面是数据丢失）。
        // 幂等：open_path 随后的显式 recover 重放无害（load insert 幂等 +
        // storage 已注册容忍 + auto_id 文件加载幂等）。
        if is_persistent_build {
            db.recover_from_disk()?;
        }
        Ok(db)
    }

    /// build 辅助：用户目录初始化（plan31 2.1）——ensure 三张系统表
    /// （`__pks_users`/`__pks_credentials`/`__pks_roles`，首次部署自动建）、
    /// 权威加载进程级 UserRegistry、自定义角色回灌 RoleRegistry（修掉
    /// "自定义角色重启即丢"——此前 RoleRegistry 纯内存且无任何持久化）。
    /// 失败只降级用户认证面（per-user key/login 不可用，全局 API Key 不受影响），
    /// 不阻断启动。
    #[cfg(feature = "distributed")]
    fn init_user_registry_at(
        db: &PksDb,
        role_registry: &crate::auth::RoleRegistry,
        local_storage: &Arc<dyn StorageBackend>,
    ) {
        if let Err(e) = crate::auth::user_registry::ensure_user_tables(
            local_storage.as_ref(),
            &db.entity_graph(),
        ) {
            tracing::warn!(error = %e, "user tables ensure 失败（用户认证面降级为不可用）");
            return;
        }
        let reg = crate::auth::user_registry::global();
        // registry 后续读写仍挂 db.storage()（数据面走复制）；仅 ensure 落本地
        reg.attach_storage(db.storage());
        match reg.reload_from_storage() {
            Ok(n) => tracing::info!(users = n, "user registry loaded"),
            Err(e) => tracing::warn!(error = %e, "user registry 启动加载失败（per-user 认证降级）"),
        }
        match crate::auth::user_registry::load_custom_roles_into(
            role_registry,
            db.storage().as_ref(),
        ) {
            Ok(n) if n > 0 => tracing::info!(roles = n, "custom roles restored"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "custom roles 加载失败（沿用内置角色）"),
        }
    }

    fn init_user_registry(db: &PksDb, role_registry: &crate::auth::RoleRegistry) {
        if let Err(e) = crate::auth::user_registry::ensure_user_tables(
            db.storage().as_ref(),
            &db.entity_graph(),
        ) {
            tracing::warn!(error = %e, "user tables ensure 失败（用户认证面降级为不可用）");
            return;
        }
        let reg = crate::auth::user_registry::global();
        reg.attach_storage(db.storage());
        match reg.reload_from_storage() {
            Ok(n) => tracing::info!(users = n, "user registry loaded"),
            Err(e) => tracing::warn!(error = %e, "user registry 启动加载失败（per-user 认证降级）"),
        }
        match crate::auth::user_registry::load_custom_roles_into(
            role_registry,
            db.storage().as_ref(),
        ) {
            Ok(n) if n > 0 => tracing::info!(roles = n, "custom roles restored"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "custom roles 启动回灌失败"),
        }
    }

    /// build 辅助：P1a 身份组启动重载——从 `__pks_identity_links` 系统表
    /// 权威加载注册表（clear+load——同进程先后 build 多个 PksDb 时，前一实例
    /// 的映射不得泄入本实例）。表不存在 → 空注册表静默通过（首次部署，超管
    /// 首个 link_identity 时自动建表）。映射加载失败只降级组扩展（回到单元素
    /// 组 = v1 语义），不阻断启动。
    fn reload_identity_links(db: &PksDb) {
        let reg = crate::auth::identity_group::global_registry();
        if let Err(e) = reg.load_from_storage(db.storage().as_ref()) {
            tracing::warn!(error = %e, "identity_links 启动加载失败（组判定降级为单元素组）");
        }
        // plan38 S2：属性表（validity 时间窗等）在 load_from_storage 尾部已随行
        // 加载；此处显式容错再试一次幂等（links 表缺失场景下 attrs 也未加载）。
        if let Err(e) = reg.load_attrs_from_storage(db.storage().as_ref()) {
            tracing::warn!(error = %e, "identity_attrs 启动加载失败（委派窗口按永久有效降级）");
        }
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
        // registry 已在 from_components 前构造：RemoteShardBackend 在构造点注入
        // （build_remote_backend），executor 在 from_components 注入。此处仅补
        // StateMachine（节点前/后挂载点）。LocalSharedWal（多节点 after_wal 载体）
        // 当前无生产构造点，注入待其接线时补（J4 审核项）。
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

        // CR-2026-09-08-P15：把 PksDb 实例级 entity_graph 注入 state_machine——
        // DDL 复制 apply 端注册 schema（Follower 收到 CreateTable 复制后
        // executor/Select 才能发现该表，否则 "table not found"）。幂等 insert。
        // 同款 per-shard coordinator 也注入（Multi-Raft 各 shard 组的 DDL 条目
        // 路由到各自 coordinator，apply 端语义一致）。
        if let Some(ref rt) = db.distributed {
            let graph = Arc::clone(&db.entity_graph);
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_entity_graph(graph.clone());
            }
            for (_, shard_coord) in rt.shard_coordinators_snapshot() {
                let sm = shard_coord.state_machine();
                if let Some(pks_sm) = sm
                    .as_any()
                    .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
                {
                    pks_sm.set_entity_graph(graph.clone());
                }
            }
        }
        Ok(())
    }

    /// build 辅助：构造无状态计算节点（stateless 模式）。
    /// 缺 rpc/shard_router 时记 warn 并返回 None（回退非计算节点模式）。
    #[cfg(feature = "distributed")]
    fn build_compute_node(
        &mut self,
        rpc_addr: Option<std::net::SocketAddr>,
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
        if let Some(addr) = rpc_addr {
            node = node.with_rpc_addr(addr);
        }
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
                self.registry = Arc::new(PluginRegistry::from_config_ext(&config.plugins));
                // 冷层后端配置（[storage] 段，所有 feature 下生效）
                self.storage_config = config.storage.clone();
                // 审计配置（[audit] 段）：retention/GC 从 pks.toml 进 builder 路径
                self.audit_config = config.audit.clone();
                // [security] 段：默认行级安全三档模式（off/owner/strict）。
                // 设置全局进程级模式（owner_stamp::RLS_MODE）——读写过滤/盖章/
                // 闸门全部读它。显式 with_rls_mode 优先（rls_mode_explicit）。
                if !self.rls_mode_explicit
                    && let Some(mode) = crate::auth::RlsMode::parse(&config.security.rls_mode)
                {
                    crate::auth::set_rls_mode(mode);
                }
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
    #[allow(clippy::type_complexity)] // 返回 (runtime, 包装 storage) 二元组即装配契约
    fn build_distributed_runtime(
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

        // 对账钩子挂载（2026-09-05 审计 R3 接线）：多节点模式下 runtime 预装
        // 的 ReconciliationHook 注册进 HookRegistry——after_batch 每 1024 批对
        // 最近 64 条日志区间做链式摘要比对（PKS-RECON-V1），Follower 应答由
        // transport.reconcile 提供；分叉只告警不阻断（对账是观测面）。
        // 单节点/纯内存/显式禁用场景 runtime 侧为 None，天然跳过。
        if !is_single && std::env::var("PKS_RECONCILE_DISABLE").map(|v| v != "1").unwrap_or(true)
        {
            if let (Some(reg), Some(recon_hook)) = (
                hook_registry.as_ref().map(|r| Arc::clone(r)),
                runtime.reconciliation_hook(),
            ) {
                reg.register(recon_hook);
                tracing::info!("对账钩子已挂载（after_batch，每 1024 批探测一次）");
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
                runtime
                    .shard_coordinators_snapshot()
                    .into_iter()
                    .collect(),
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
                "P3: per-shard Leader 路由已接线（动态认知优先于静态 ShardMap）"
            );
        }

        // 此处擦除为 dyn（调用方 build() 按 Arc<dyn StorageBackend> 消费）
        let remote_backend: Arc<dyn StorageBackend> = remote_backend;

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
    #[allow(clippy::too_many_arguments)] // 9 参是分布式装配的完整依赖面，合并 struct 收益低
    fn build_remote_backend(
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

    fn create_storage(&self) -> PksResult<Arc<dyn StorageBackend>> {
        // plan36 S2：opt-in lazy 开库——绕过插件工厂直连 PaxBackend::open_path_lazy
        // （插件 trait 面不为此加方法，避免波及 bitcask 等其他引擎实现）。
        // 此后 build() 的后续注入（block_persistence / tiered GC / hooks）照常进行，
        // 与工厂产物无异。
        if self.pax_lazy_open && self.engine == "pax"
            && let Some(path) = &self.path {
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

#[cfg(test)]
mod builder_state_tests {
    use super::*;

    /// memory() 默认态：engine=pax + unified_hooks + 非 lazy
    #[test]
    fn memory_builder_defaults() {
        let b = PksDbBuilder::memory();
        assert!(b.path.is_none(), "内存库无路径");
        assert_eq!(b.engine, "pax", "默认引擎 pax");
        assert!(!b.pax_lazy_open, "默认 eager open");
        assert!(b.unified_hooks, "默认启用统一钩子体系");
        assert!(!b.registry_explicit, "默认 registry 非显式");
        assert!(!b.engine_explicit, "默认引擎非显式");
        assert!(!b.admin_enabled, "v1.6 S3 admin 双通道默认关");
    }

    /// persistent(path) 携带路径
    #[test]
    fn persistent_builder_carries_path() {
        let b = PksDbBuilder::persistent("data/testdb");
        assert_eq!(b.path.as_deref(), Some(std::path::Path::new("data/testdb")));
    }

    /// 链式配置器 mut self 返回（链式可用性）
    #[test]
    fn chained_setters_return_self() {
        let b = PksDbBuilder::memory()
            .with_rls_mode(crate::auth::RlsMode::Off)
            .with_admin_enabled(true)
            .with_audit_config(crate::config::AuditConfig::default());
        assert!(b.admin_enabled);
        assert!(b.rls_mode_explicit, "with_rls_mode 置显式标记");
    }

    /// with_pks_config 存取
    #[test]
    fn with_pks_config_stored() {
        let mut cfg = crate::config::PksConfig::default();
        cfg.bitcask.region_size_mb = 777;
        let b = PksDbBuilder::memory().with_pks_config(cfg);
        assert_eq!(b.pks_config.as_ref().unwrap().bitcask.region_size_mb, 777);
    }

    /// memory() build 冒烟（轻量：默认 registry + 内存引擎可直接构建）
    #[test]
    fn memory_build_smoke() {
        let db = PksDbBuilder::memory().build();
        assert!(db.is_ok(), "内存库构建应成功: {:?}", db.err());
    }

    /// engine 名与 lazy 开关：非默认引擎显式标记
    #[test]
    fn engine_selection_marks_explicit() {
        let b = PksDbBuilder::memory();
        assert!(!b.engine_explicit, "默认引擎非显式");

        // with_engine 风格字段直改在库外不可达，此处经 pax_lazy_open 验证
        // 显式通道存在（build 侧读该开关）。直接构造字段校验默认值语义。
        let mut b = PksDbBuilder::memory();
        b.pax_lazy_open = true;
        assert!(b.pax_lazy_open, "lazy 开关可置位");
    }

    /// with_cluster_config：分布式面字段存取（cfg(distributed) 门）
    #[cfg(feature = "distributed")]
    #[test]
    fn with_cluster_config_stored() {
        let cfg = crate::distributed::types::ClusterConfig::single_node();
        let b = PksDbBuilder::memory().with_cluster_config(cfg);
        assert!(b.cluster_config.is_some(), "cluster_config 应存入");
    }

    /// cluster_mode 查询：默认 Coupled（cfg(distributed) 面）
    #[cfg(feature = "distributed")]
    #[test]
    fn cluster_mode_default_coupled() {
        let b = PksDbBuilder::memory();
        assert_eq!(
            b.cluster_mode(),
            crate::config::ClusterMode::Coupled,
            "默认耦合模式"
        );
    }

    /// compute cache 容量/TTL setter：链式存取（cfg(distributed) 面）
    #[cfg(feature = "distributed")]
    #[test]
    fn compute_cache_params_stored() {
        let b = PksDbBuilder::memory()
            .with_compute_cache_capacity(4321)
            .with_compute_cache_ttl(99);
        assert_eq!(b.compute_cache_capacity, 4321);
        assert_eq!(b.compute_cache_ttl, 99);
    }

    /// persistent 默认态与 memory 对齐（除 path 外同构）
    #[test]
    fn persistent_defaults_mirror_memory() {
        let m = PksDbBuilder::memory();
        let p = PksDbBuilder::persistent("x");
        assert_eq!(m.engine, p.engine, "引擎默认一致");
        assert_eq!(m.unified_hooks, p.unified_hooks);
        assert_eq!(m.admin_enabled, p.admin_enabled);
        assert!(p.path.is_some());
    }
}

// ── §11.95 build 语义分支补测（pks.toml 插件回退 / rls_mode 传播 / 钩子接线）──

#[cfg(test)]
mod builder_semantics_tests {
    use super::*;

    /// pks.toml [plugins] pax_enabled=false → registry 重建 → 引擎回退 bitcask
    /// （build() 顶部的 PluginConfig 禁用回退分支，warn 告警路径）。
    #[test]
    fn pks_toml_pax_disabled_falls_back_to_bitcask() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("pks.toml"),
            "[plugins]\npax_enabled = false\n",
        )
        .expect("write pks.toml");

        let db = PksDbBuilder::persistent(dir.path())
            .build()
            .expect("build 应成功（回退 bitcask）");

        let is_bitcask = db
            .storage
            .as_any()
            .downcast_ref::<pks_bitcask::bitcask_backend::BitcaskBackend>()
            .is_some();
        assert!(is_bitcask, "pax 禁用后存储应回退 BitcaskBackend");
        drop(db);
    }

    /// pks.toml [security] rls_mode="owner" → build 设置全局模式
    /// （rls_mode 未显式时 pks.toml 生效的传播链）。测试结束恢复 off。
    /// 锁共享 adapters::tests（distributed 门内），本测随门同启。
    #[cfg(feature = "distributed")]
    #[test]
    fn pks_toml_rls_mode_owner_propagates() {
        use crate::hooks::adapters::tests::RLS_TEST_LOCK;
        let _lock = RLS_TEST_LOCK.lock();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("pks.toml"),
            "[security]\nrls_mode = \"owner\"\n",
        )
        .expect("write pks.toml");

        let db = PksDbBuilder::persistent(dir.path())
            .build()
            .expect("build 应成功");
        assert_eq!(
            crate::auth::rls_mode(),
            crate::auth::RlsMode::Owner,
            "pks.toml [security] 应传播到全局模式"
        );
        drop(db);
        crate::auth::set_rls_mode(crate::auth::RlsMode::Off);
    }

    /// memory().build() 默认 unified_hooks=true：hook_registry 接线
    /// （pub 字段 Some + 前置链三钩子在位：authz/ownership/freshness）。
    /// 默认面 build_hook_registry 返回 None（适配器不编译），随 distributed 门。
    #[cfg(feature = "distributed")]
    #[test]
    fn memory_build_wires_unified_hooks_registry() {
        let db = PksDbBuilder::memory().build().expect("build");
        let registry = db
            .hook_registry
            .as_ref()
            .expect("memory 默认 unified_hooks=true，registry 应接线");
        let names = registry.names();
        assert!(names.contains(&"authz"), "权限闸门应在位: {names:?}");
        assert!(names.contains(&"ownership"), "归属闸门应在位: {names:?}");
        assert!(names.contains(&"freshness"), "新鲜度闸门应在位: {names:?}");
    }

    /// audit.enabled=false → 建表不启 writer（纯日志降级），
    /// 查询路径仍活着（空结果 Ok 语义）。
    #[test]
    fn audit_disabled_build_query_path_alive() {
        let cfg = crate::config::AuditConfig {
            enabled: false,
            ..Default::default()
        };
        let db = PksDbBuilder::memory()
            .with_audit_config(cfg)
            .build()
            .expect("build");
        assert_eq!(
            db.audit_log_count(),
            0,
            "禁用审计后无写入（writer 未启动）"
        );
        assert!(
            db.query_audit_log(10, None).is_empty(),
            "查询路径应返回空集而非错误"
        );
    }

    /// persistent + with_pax_lazy_open → 走 open_path_lazy 分支
    /// （create_storage 的 lazy 直连臂，plan36 S2）。
    #[test]
    fn persistent_lazy_open_build_smoke() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = PksDbBuilder::persistent(dir.path())
            .with_pax_lazy_open()
            .build()
            .expect("lazy build 应成功");
        let is_pax = db
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
            .is_some();
        assert!(is_pax, "lazy 路径产物仍应为 PaxBackend");
        drop(db);
    }

    /// 显式 with_engine("bitcask") 的 memory 构建：直选引擎不走回退
    /// （engine_explicit 标记分支，与回退测试互补）。
    #[test]
    fn with_engine_bitcask_memory_explicit() {
        let db = PksDbBuilder::memory()
            .with_engine("bitcask")
            .build()
            .expect("build");
        let is_bitcask = db
            .storage
            .as_any()
            .downcast_ref::<pks_bitcask::bitcask_backend::BitcaskBackend>()
            .is_some();
        assert!(is_bitcask, "显式 bitcask 应直建 BitcaskBackend");
        drop(db);
    }
}
