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

// ===== 模块拆分（2026-09-26，自原 1691 行单文件按构建阶段拆出）=====
// 配置链（with_* builder 方法）
mod builder_entry;
// 层级修正：build_hook_registry 已拆至 crate 根 db_drop.rs
pub(crate) use crate::db_drop::build_hook_registry;
// build() 主构建流程
mod builder_build;
// 用户/角色/持久化初始化与分布式后置接线
mod builder_init;
// PKS toml 配置加载
mod builder_config;
// 分布式运行时/传输/分片路由构建
mod builder_distributed;

pub(crate) use builder_build::*;
pub(crate) use builder_config::*;
pub(crate) use builder_distributed::*;
pub(crate) use builder_entry::*;
pub(crate) use builder_init::*;

#[cfg(test)]
mod builder_tests;
#[cfg(test)]
mod builder_distributed_tests;
