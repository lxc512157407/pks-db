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
    pub fn with_transport(mut self, transport: Arc<dyn crate::distributed::transport::ReplicationTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// 注入自定义 RPC 客户端（不指定时：单节点用 PassthroughRpc，多节点用 GrpcNodeClient）
    #[cfg(feature = "distributed")]
    pub fn with_rpc_client(mut self, client: Arc<dyn crate::distributed::remote_backend::NodeRpcClient>) -> Self {
        self.rpc_client = Some(client);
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
        if !self.registry_explicit {
            if let Some(ref path) = self.path {
                let cfg_path = path.join("pks.toml");
                if cfg_path.exists() {
                    match crate::config::PksConfig::load(&cfg_path) {
                        Ok(config) => {
                            self.registry = Arc::new(PluginRegistry::from_config(&config.plugins));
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
            }
        }
        let local_storage = self.create_storage()?;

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
        let (runtime_opt, wrapped_storage): (
            Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
            Arc<dyn StorageBackend>,
        ) = if let Some(cluster_config) = self.cluster_config.take() {
            let local_id = cluster_config.local_id;
            let node_count = cluster_config.nodes.len();
            let is_single = cluster_config.replication.is_single_node();

            // 1. 选择传输层（用户注入 > 默认值）
            //
            // 选择策略：
            // - 单节点：PassthroughTransport（零开销）
            // - 多节点 + distributed-grpc feature：GrpcTransport（真实网络复制）
            // - 多节点 + 默认 feature：PassthroughTransport（带警告，仅供本地测试）
            let transport = if let Some(t) = self.transport.take() {
                t
            } else if is_single {
                Arc::new(crate::distributed::transport::PassthroughTransport)
                    as Arc<dyn crate::distributed::transport::ReplicationTransport>
            } else {
                #[cfg(feature = "distributed-grpc")]
                {
                    use crate::distributed::grpc_transport::GrpcTransport;
                    Arc::new(GrpcTransport::from_config(&cluster_config))
                        as Arc<dyn crate::distributed::transport::ReplicationTransport>
                }
                #[cfg(not(feature = "distributed-grpc"))]
                {
                    tracing::warn!(
                        nodes = node_count,
                        "多节点模式未启用 `distributed-grpc` feature，回退到 PassthroughTransport（仅供本地测试）"
                    );
                    Arc::new(crate::distributed::transport::PassthroughTransport)
                        as Arc<dyn crate::distributed::transport::ReplicationTransport>
                }
            };

            // 2. 构造 DistributedRuntime（state_machine 持有原始 storage 引用）
            let runtime = crate::distributed::runtime::DistributedRuntime::builder()
                .config(cluster_config.clone())
                .transport(Arc::clone(&transport))
                .storage(Arc::clone(&local_storage) as Arc<dyn StorageBackend>)
                .hlc(Arc::new(crate::distributed::hlc::HlcClock::new(local_id)))
                .build();

            // 3. 从 runtime 获取 hook（含表级 AckLevel 配置）
            let hook = runtime.replication_hook();

            // 4. 选择 RPC 客户端（用户注入 > 默认值）
            let rpc: Arc<dyn crate::distributed::remote_backend::NodeRpcClient> =
                if let Some(c) = self.rpc_client.take() {
                    c
                } else if is_single {
                    use crate::distributed::remote_backend::PassthroughRpc;
                    Arc::new(PassthroughRpc)
                } else {
                    #[cfg(feature = "distributed-grpc")]
                    {
                        use crate::distributed::grpc_node_client::GrpcNodeClient;
                        Arc::new(GrpcNodeClient::from_config(&cluster_config))
                            as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
                    }
                    #[cfg(not(feature = "distributed-grpc"))]
                    {
                        use crate::distributed::remote_backend::PassthroughRpc;
                        tracing::warn!(
                            "多节点模式未启用 `distributed-grpc` feature，使用 PassthroughRpc（跨节点转发不可用）"
                        );
                        Arc::new(PassthroughRpc)
                            as Arc<dyn crate::distributed::remote_backend::NodeRpcClient>
                    }
                };

            // 5. 用 RemoteShardBackend 包装原始 storage
            let remote_backend = crate::distributed::remote_backend::RemoteShardBackend::new(
                Arc::clone(&local_storage),
                cluster_config,
                hook,
                rpc,
            )
            .with_read_decider(Arc::clone(&runtime.read_decider));

            tracing::info!(
                %local_id,
                node_count,
                single_node = is_single,
                "分布式运行时已启用，storage 已包装为 RemoteShardBackend"
            );

            (Some(Arc::new(runtime)), Arc::new(remote_backend) as Arc<dyn StorageBackend>)
        } else {
            (None, local_storage)
        };

        #[cfg(not(feature = "distributed"))]
        let wrapped_storage: Arc<dyn StorageBackend> = local_storage;

        let mut db = PksDb::from_components(wrapped_storage, self.registry, self.path)?;

        #[cfg(feature = "distributed")]
        {
            db.distributed = runtime_opt;
        }

        Ok(db)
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
