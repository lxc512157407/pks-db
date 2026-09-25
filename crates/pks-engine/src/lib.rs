//! pks-engine — PKS-DB 装配层（Plan34 S5-批A）
//!
//! 原根包 `src/engine`（15 文件 6.9K）+ `src/hooks` 具体插件（adapters/write_logger）
//! + `src/plugin` 实现域（storage/index/index_impl + 测试）整体迁入。
//!
//! PksDb/PksDbBuilder 装配 + 全部具体 hooks 插件 + PluginRegistryExt 装配面。
//!
//! 别名区保持域内文件 `crate::X` root 时代路径零改动。

// ========================================================================
// Plan34 别名区：域内文件 root 时代 crate:: 路径零改动
// ========================================================================
// distributed → pks_distributed（engine 122 处 cfg(distributed) 面内引用；
// node_auth 门 crypto-gm、grpc 面门 distributed，与 root src/distributed/mod.rs 同构）
#[cfg(feature = "distributed")]
pub mod distributed {
    pub use pks_distributed::*;
    #[cfg(feature = "crypto-gm")]
    pub use pks_distributed::node_auth;
}
// error/entity/lock_util → pks_common
pub use pks_common::error;
pub use pks_common::entity;
pub use pks_common::lock_util;
// cache/executor/execution → pks_executor（root 面：cache 是 executor 子域转发）
pub use pks_executor::cache;
pub mod executor {
    pub use pks_executor::*;
    #[cfg(feature = "distributed")]
    pub use pks_executor::init_distributed_hlc;
}
pub mod execution {
    pub use pks_executor::execution::*;
}
// protocol → pks_protocol + audit_log/audit_table 回转 executor（root 面同构）
pub mod protocol {
    pub use pks_protocol::*;
    pub use pks_common::protocol_types::response_batch::{
        DsqpBatchTransaction, DsqpInteractiveTransaction,
    };
    pub mod event {
        pub use pks_common::change_event::*;
    }
    pub mod audit_log {
        pub use pks_executor::audit::audit_log::*;
    }
    pub mod audit_table {
        pub use pks_executor::audit::audit_table::*;
    }
}
// storage → root storage/mod.rs 同构合成门面（engine/hooks 消费的 14 子域实测面）
pub mod storage {
    // pks_backend：root 是 pks_common 合成门面 + types/decimal 子模块转发
    pub mod pks_backend {
        pub use pks_common::storage_backend::*;
        pub use pks_common::value::{CompactValue, Row};
        pub mod types {
            pub use pks_common::value::{CompactValue, Row, SmallStr};
        }
        pub mod decimal {
            pub use pks_common::decimal::*;
        }
    }
    pub use pks_storage::pax_backend;
    pub use pks_storage::table;
    pub use pks_storage::ttl;
    pub use pks_storage::wal;
    pub use pks_bitcask::region;
    pub use pks_storage::observer;
    pub use pks_storage::tiered_store;
    // auto_embed：root shim → pks_graph::storage::auto_embed
    pub use pks_graph::storage::auto_embed;
    // materialized_view：root shim → pks_matview（同层名）
    pub use pks_matview::materialized_view;
    pub use pks_bitcask::camal_tuner;
    pub use pks_bitcask::bitcask_backend;
    // bm25：root 面 storage::bm25 → pks_fulltext
    pub use pks_fulltext::bm25;
    // vector：root 面 storage::vector → pks_vector 顶层 re-export
    pub use pks_vector::vector;
}
// auth → pks_auth + write_logger 族回转本 crate hooks（root 面同构：leader_dml_hooks shim）
pub mod auth {
    pub use pks_auth::*;
    pub use crate::hooks::write_logger::{
        AuditLogManagerLogger, LogContext, NoopWriteLogger, WriteLogger,
        map_wal_op_to_sensitivity,
    };
    pub mod leader_dml_hooks {
        pub use crate::hooks::write_logger::*;
    }
}

// config → pks_config（顶层符号经 re-export 转发；域内用 crate::config::X 路径）
pub use pks_config::{
    ConfigApplyReport, ConfigFieldFailure, PKS_CONFIG_VERSION, PksConfig, diff_config_fields,
};
pub mod config {
    pub use pks_config::ConfigApplyReport;
    pub use pks_config::ConfigFieldFailure;
    pub use pks_config::PKS_CONFIG_VERSION;
    pub use pks_config::PksConfig;
    pub use pks_config::diff_config_fields;
    pub use pks_config::cluster::{ClusterConfigSection, ClusterMode, NodeConfigEntry};
    pub use pks_config::subconfigs::*;
    pub use pks_config::env_override;
}
// crypto → pks_crypto；monitoring → pks_obs；net_guard → pks_obs::net_guard 模块
pub use pks_crypto as crypto;
pub use pks_obs as monitoring;
pub use pks_obs::net_guard;
// engine 自指（域内 builder 用 crate::engine::PksDb 路径）
pub mod engine {
    pub use crate::PksDb;
    pub use crate::PksDbBuilder;
    pub use crate::ConfigHolder;
    pub use crate::learner::{NoopUnifiedLearner, TableStatsSnapshot, UnifiedLearner};
}

use crate::cache::CacheManager;
use crate::entity::{EntityDef, RelationGraph};
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::plugin::PluginRegistry;
use crate::protocol::DsqpRequest;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::table::TableHandle;
use crate::storage::ttl::TtlManager;
use std::sync::Arc;
use tokio::task::JoinSet;

pub mod hooks;
pub mod plugin;

mod builder;
mod engine_config;
mod config_holder;
mod table_handles;
pub mod alter;
pub mod learner;
pub use learner::{NoopUnifiedLearner, TableStatsSnapshot, UnifiedLearner};
/// plan45 S4a：全局内存仲裁记账骨架（零降级，只可观测；S4b/c 分期接降级）。
pub mod memory_arbiter;
#[cfg(feature = "vector-search")]
mod vector_persist;
// BATCH-42-🔴-1：学习态持久化（宪法红线 4——九学习器接到 flush/recover 生命周期）。
// 不设 feature 门：tokenizer/QueryTracker 在默认编译面即存在。
mod learning_persist;

pub use builder::PksDbBuilder;
pub use engine_config::revert_failed_fields;
#[doc(hidden)]
pub use config_holder::ConfigHolder;

/// PKS-DB 数据库引擎
///
/// Clone（CR-2026-09-08 控制面 E2E）：浅共享句柄——全字段 Arc/ArcSwap/DashMap，
/// 克隆得到的两个实例指向同一引擎（schema 锁/配置/表句柄同源），等价于同一
/// 实例的两个引用。用途：同一 PksDb 既被嵌入方直接持有，又按值传给需要所有权
/// 的入口层（如 MCP `serve_http(db, addr)`）。不是快照/深拷贝。
#[derive(Clone)]
pub struct PksDb {
    pub storage: Arc<dyn StorageBackend>,
    /// 持久化的 DSQP 执行器实例（承载所有实例级状态）
    pub executor: Arc<DsqpExecutor>,
    /// 实体注册表（实例级隔离，Plan 4 P4.R1）
    ///
    /// 共享给所有衍生 DsqpExecutor（async/backup/restore），替代全局 ENTITY_GRAPH。
    pub entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 关系图实例（实例级隔离，Plan 4 P4.R1：替代全局 RELATION_GRAPH）
    ///
    /// 与 entity_graph 同源，由 PksDb 持有共享 Arc，所有衍生 executor 注入同一份引用。
    pub relation_graph: Arc<RelationGraph>,
    /// Schema 变更锁（实例级互斥）。
    ///
    /// 序列化 create_table / drop_table / clear_all_schemas 等 DDL 操作，
    /// 防止并发 schema 变更导致 entity_graph 与 relation_graph 分歧（TOCTOU）：
    /// register_entity 是「DashMap.insert + relation_graph.register」组合操作，
    /// 两步之间若插入并发的 remove_entity，会导致两图状态不一致。
    /// 读取 schema（get_entity / list_entities）走 DashMap 无锁读，不受影响。
    schema_lock: Arc<parking_lot::Mutex<()>>,
    /// 向量索引持久化目录（open_path 时设置）
    persist_dir: Option<std::path::PathBuf>,
    /// 插件注册中心（Plan 6 插件化架构）
    registry: Arc<PluginRegistry>,
    /// 当前配置快照（Plan 5 S5.20：ArcSwap 热切换）
    pub config_holder: config_holder::ConfigHolder,
    /// 表级组合句柄（Plan 5 S5.14/S5.15）
    table_handles: dashmap::DashMap<String, Arc<TableHandle>>,
    /// 后台本地化去重集合：正在复制的外部表名。
    ///
    /// 路由器是每请求新建（非长驻），无法在自身存这个状态；放在 PksDb（长驻 + Arc 共享）
    /// 让同一外部表的并发查询只触发**一次**后台复制，避免重复 spawn 浪费资源。
    /// 复制结束（成功/失败）必须移除条目。
    localizing: dashmap::DashSet<String>,
    /// S-3 修复：实例级缓存管理器（替代全局静态缓存）
    pub(crate) cache_manager: Arc<CacheManager>,
    /// S-3 修复：实例级TTL管理器（替代全局静态TTL）
    ttl_manager: Arc<TtlManager>,
    /// SQL 跨请求事务注册表槽（实例级，跨 HTTP 请求共享）。
    ///
    /// 让 `BEGIN/COMMIT/ROLLBACK` 能跨请求工作（见 datafusion 域 txn_session_registry 模块）。
    /// Plan34 #5 破环：槽位类型擦除（Any）——engine 不 import datafusion 域具体
    /// 类型（L4 ↛ L5），具体 TxnSessionRegistry 由 datafusion 域 registry_for
    /// 惰性构建（get_or_init）并 downcast 取回。
    #[cfg(feature = "datafusion-integration")]
    pub sql_txn_registry_slot: std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
    /// 分布式运行时（启用 distributed feature 时可用）
    #[cfg(feature = "distributed")]
    pub distributed: Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
    /// Phase 3: 共享 WAL（None = Phase 1/2 本地 WAL 模式）
    #[cfg(feature = "distributed")]
    pub(crate) shared_wal: Option<Arc<dyn crate::distributed::shared_wal::SharedWal>>,
    /// Phase 4: CXL 内存池（None = 未启用 CXL）
    #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
    pub(crate) cxl_pool: Option<Arc<crate::distributed::cxl_memory::CxlMemoryPool>>,
    /// CDC 变更数据捕获管理器（None = 未启用 CDC）
    #[cfg(feature = "distributed")]
    pub(crate) cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    /// D6: 集群扩缩容调度器（None = 未启用自动负载均衡）
    #[cfg(feature = "distributed")]
    pub cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    /// Phase 3: 无状态计算节点（存算分离模式下持有，build 后可 start/stop）
    #[cfg(feature = "distributed")]
    pub(crate) compute_node:
        Option<Arc<crate::distributed::stateless_compute::StatelessComputeNode>>,
    /// 统一钩子注册中心（PksHook）。入口层共享实例——HTTP/mcp（访问记录②）
    /// 和分布式层（③闸门/④WAL/节点）都经此触发。None = 走旧路径（兼容）。
    pub hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
    /// v1.6 S3：admin 双通道开关（DSQP Admin + MCP admin 工具）。
    pub admin_enabled: bool,
    /// plan31 2.1：实例持有 RoleRegistry 引用（管理面 CRUD 用；与
    /// executor/AuthzHook/state_machine 共享同一份实例）。
    pub(crate) role_registry: Arc<crate::auth::rbac::RoleRegistry>,
}

impl PksDb {
    /// 12 参是完整装配面（distributed feature 再增 shared_wal/cxl_pool），合并 struct 会打乱既有调用点。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_components(
        storage: Arc<dyn StorageBackend>,
        registry: Arc<PluginRegistry>,
        persist_dir: Option<std::path::PathBuf>,
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
        #[cfg(feature = "distributed")] shared_wal: Option<
            Arc<dyn crate::distributed::shared_wal::SharedWal>,
        >,
        #[cfg(all(feature = "distributed", feature = "experimental-cxl"))] cxl_pool: Option<
            Arc<crate::distributed::cxl_memory::CxlMemoryPool>,
        >,
        #[cfg(feature = "distributed")] cdc_manager: Option<
            Arc<crate::distributed::cdc::DistributedCdcManager>,
        >,
        #[cfg(feature = "distributed")] cluster_scaler: Option<
            Arc<crate::distributed::scaler::ClusterScaler>,
        >,
        #[cfg(feature = "distributed")] compute_node: Option<
            Arc<crate::distributed::stateless_compute::StatelessComputeNode>,
        >,
        role_registry: Option<Arc<crate::auth::rbac::RoleRegistry>>,
        hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
        admin_enabled: bool,
    ) -> PksResult<Self> {
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(RelationGraph::new());
        // P4.R1：把 entity_graph 注入到 storage 后端，使其与 PksDb 共享同一份注册表。
        // 这样 create_table 写入的 schema 在 storage 层的 get_field_names /
        // deserialize_row_with_graph 查询中可见，修复 entity_graph 不同步问题。
        storage.inject_entity_graph(Arc::clone(&entity_graph));
        // 审计表 schema 补注册（幂等）：builder 路径 attach_storage 用临时 graph
        // （writer/恢复链只需 storage），但 executor 的表存在性校验与 DSQP Select
        // 走这里的真实 entity_graph——不补注册则 Select __audit_log 报
        // TableNotFound（open_with_config 路径已注册，此处幂等无害）。
        {
            use crate::protocol::audit_table::ensure_audit_log_table;
            if let Err(e) = ensure_audit_log_table(&storage, &entity_graph, &relation_graph) {
                tracing::warn!(error = %e, "审计表 schema 补注册失败（Select __audit_log 将不可用）");
            }
        }
        // 下一代 Region 架构：从 BitcaskBackend 提取 RegionManager 视图，注入 executor
        // 供 planner_core::plan() 做 ZoneMap/Bloom 裁剪（Breaking Change 入口）。
        let region_mgr = storage
            .as_any()
            .downcast_ref::<crate::storage::bitcask_backend::open::BitcaskBackend>()
            .map(|bb| {
                let bitcask_metas = bb.engine.regions.region_metas();
                Arc::new(crate::storage::region::RegionManager::from_bitcask_metas(
                    bitcask_metas,
                ))
            });
        // F6: 创建唯一的实例级 CacheManager，同时注入 executor 与 PksDb，
        // 确保主执行器与衍生执行器（async/backup/restore）共享同一份结果缓存。
        let cache_manager = Arc::new(CacheManager::with_defaults());
        // S-3 修复：创建实例级TTL管理器
        let ttl_manager = Arc::new(TtlManager::new());
        // D1：实例级审计管理器已由调用方（PksDbBuilder.build 内 attach_storage /
        // open_with_config）创建并 attach storage。
        // 此处直接使用，保证 hook 与 executor 共享同一实例。
        // D3：实例级物化视图管理器（替代全局 GLOBAL_VIEW_MANAGER）
        #[cfg(feature = "mat-view")]
        let view_manager =
            Arc::new(crate::storage::materialized_view::MaterializedViewManager::new());
        // D3：实例级 CAMAL 调优缓存（替代全局 GLOBAL_CAMAL_CACHE），同步注入存储层
        let camal_cache = Arc::new(crate::storage::camal_tuner::CamalParamsCache::new());
        storage.set_camal_cache(Arc::clone(&camal_cache));
        // 并发隔离基础设施：共享表锁 map（PK TOCTOU + 脏读 2PL）与表版本号 map（缓存
        // fencing）。主执行器与衍生执行器必须共享同一份，否则并发写跨执行器不互斥。
        let table_locks = Arc::new(dashmap::DashMap::new());
        let table_generations = Arc::new(dashmap::DashMap::new());
        let executor = DsqpExecutor::new(Arc::clone(&storage))
            .with_entity_graph(Arc::clone(&entity_graph))
            .with_relation_graph(Arc::clone(&relation_graph))
            .with_region_manager(region_mgr)
            .with_cache_manager(Arc::clone(&cache_manager))
            .with_ttl_manager(Arc::clone(&ttl_manager))
            .with_audit_manager(audit_manager)
            .with_admin_enabled(admin_enabled);
        #[cfg(feature = "mat-view")]
        let executor = executor.with_view_manager(view_manager);
        // D6/D9：注入 cdc_manager 和 cluster_scaler（在 Arc 包裹前）
        #[cfg(feature = "distributed")]
        let executor = executor
            .with_cdc_manager(cdc_manager.clone())
            .with_cluster_scaler(cluster_scaler.clone());
        let executor = executor
            .with_camal_cache(camal_cache)
            .with_table_locks(Arc::clone(&table_locks))
            .with_table_generations(Arc::clone(&table_generations))
            .with_saga_journal_dir_opt(persist_dir.clone())
            .with_persist_dir(persist_dir.clone());
        // F1 修复（🔴-17.6/18.116 收尾）：builder 构造的 HookRegistry 注入 executor
        // dispatch 写路径——AuthzHook/FreshnessHook/OwnershipGateHook 在 WAL 前
        // 闸门触发 + on_access 访问记录。非分布式形态此前 registry 建而不接
        // （47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留），闸门对嵌入式/C/S 写路径静默失效。
        let executor = match &hook_registry {
            Some(reg) => executor.with_hook_registry(Arc::clone(reg)),
            None => executor,
        };
        let executor = Arc::new(
            executor
                // Plan 23 S23.1：注入 RBAC 授权器（fail-closed 默认，仅超管理员放行）
                .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(
                    role_registry
                        .clone()
                        .unwrap_or_else(|| Arc::new(crate::auth::RoleRegistry::default())),
                ))),
        );
        Ok(Self {
            storage,
            executor,
            entity_graph,
            relation_graph,
            schema_lock: Arc::new(parking_lot::Mutex::new(())),
            persist_dir,
            registry,
            config_holder: config_holder::ConfigHolder::default(),
            table_handles: dashmap::DashMap::new(),
            localizing: dashmap::DashSet::new(),
            cache_manager,
            ttl_manager,
            #[cfg(feature = "datafusion-integration")]
            sql_txn_registry_slot: std::sync::OnceLock::new(),
            #[cfg(feature = "distributed")]
            distributed: None,
            #[cfg(feature = "distributed")]
            shared_wal,
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            cxl_pool,
            #[cfg(feature = "distributed")]
            cdc_manager,
            #[cfg(feature = "distributed")]
            cluster_scaler,
            #[cfg(feature = "distributed")]
            compute_node,
            hook_registry,
            role_registry: role_registry
                .unwrap_or_else(|| Arc::new(crate::auth::RoleRegistry::default())),
            admin_enabled,
        })
    }

    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        PksDbBuilder::memory().build()
    }

    /// SQL 事务注册表槽访问器（datafusion 域 registry_for 惰性填充 + downcast）。
    #[cfg(feature = "datafusion-integration")]
    pub fn sql_txn_registry_slot(
        &self,
    ) -> &std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>> {
        &self.sql_txn_registry_slot
    }

    /// 获取分布式运行时（仅启用 distributed feature 且通过 with_cluster_config 构建时可用）
    #[cfg(feature = "distributed")]
    pub fn distributed(&self) -> Option<&Arc<crate::distributed::runtime::DistributedRuntime>> {
        self.distributed.as_ref()
    }


    /// 获取无状态计算节点（仅 with_stateless_compute 构建时可用）
    ///
    /// build 后需手动调 `.start()` 才会增量重放 SharedWal 预热缓存（若有 local_cache）。
    #[cfg(feature = "distributed")]
    pub fn compute_node(
        &self,
    ) -> Option<&Arc<crate::distributed::stateless_compute::StatelessComputeNode>> {
        self.compute_node.as_ref()
    }

    /// 统一钩子注册中心（入口层共享）。HTTP/mcp 层经此触发 `on_access`（访问记录②）；
    /// 分布式层触发 ③闸门/④WAL/节点。None = 未启用（走旧路径）。
    pub fn hook_registry(&self) -> Option<&Arc<crate::hooks::HookRegistry>> {
        self.hook_registry.as_ref()
    }

    /// 手动触发分片分裂（shard_count 翻倍）。
    ///
    /// ⚠️ 单节点视角触发，假设本节点有全集群 rpc 访问。生产级需集群协调。
    /// 需分布式模式 + 注入 rpc_client（builder.with_rpc_client）。
    #[cfg(feature = "distributed")]
    pub fn split_shards(&self, tables: &[String]) -> crate::error::PksResult<()> {
        let rt = self
            .distributed
            .as_ref()
            .ok_or_else(|| crate::error::PksError::Internal("split_shards requires distributed mode".into()))?;
        rt.split_shards(tables)?;
        Ok(())
    }

    /// 手动触发重平衡到指定 shard 数。
    #[cfg(feature = "distributed")]
    pub fn rebalance_shards(
        &self,
        target_count: u32,
        tables: &[String],
    ) -> crate::error::PksResult<()> {
        let rt = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal("rebalance_shards requires distributed mode".into())
        })?;
        rt.rebalance_shards(target_count, tables)?;
        Ok(())
    }

    /// 手动触发分片合并（shard_count 减半）。需 shard_count >= 2。
    #[cfg(feature = "distributed")]
    pub fn merge_shards(&self, tables: &[String]) -> crate::error::PksResult<()> {
        let rt = self
            .distributed
            .as_ref()
            .ok_or_else(|| crate::error::PksError::Internal("merge_shards requires distributed mode".into()))?;
        rt.merge_shards(tables)?;
        Ok(())
    }

    /// 是否已启用分布式模式
    #[cfg(feature = "distributed")]
    pub fn is_distributed(&self) -> bool {
        self.distributed.is_some()
    }

    /// 获取共享 WAL（Phase 3 存算分离模式）
    #[cfg(feature = "distributed")]
    pub fn shared_wal(&self) -> Option<&Arc<dyn crate::distributed::shared_wal::SharedWal>> {
        self.shared_wal.as_ref()
    }

    /// 获取 CXL 内存池（Phase 4 内存池化模式）
    #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
    pub fn cxl_pool(&self) -> Option<&Arc<crate::distributed::cxl_memory::CxlMemoryPool>> {
        self.cxl_pool.as_ref()
    }

    /// 获取 CDC 管理器（用于变更数据捕获）
    #[cfg(feature = "distributed")]
    pub fn cdc_manager(&self) -> Option<&Arc<crate::distributed::cdc::DistributedCdcManager>> {
        self.cdc_manager.as_ref()
    }

    /// 创建 CDC 流（拉取变更事件）
    ///
    /// 返回 `LocalCdcStream`，调用方通过 `pull(since_lsn)` 获取变更集。
    #[cfg(feature = "distributed")]
    pub fn cdc_stream(
        &self,
        consumer_id: impl Into<String>,
    ) -> Option<Arc<dyn crate::distributed::cdc::CdcStream + Send + Sync>> {
        // SAFETY: CDC 流返回全量行变更（无 owner 过滤）。当前仅进程内 API，
        // 无 HTTP/gRPC 外部端点，但任何调用方均可读取全库数据。未来暴露
        // 网络端点时必须加 owner 过滤或限制为 super-admin。
        // （plan24 P0a-1 安全网，20260825 审计发现拆分中丢失，补回。）
        tracing::warn!(target = "security", "CDC stream accessed — no owner filter applies");
        self.cdc_manager
            .as_ref()
            .map(|mgr| mgr.create_stream(consumer_id))
    }

    /// D9：接线 CDC 跨节点事件流——为 CDC 管理器注册集群所有 peer 节点的远程观察者。
    ///
    /// 在分布式模式且 CDC 管理器 + 分布式运行时都已初始化时调用：
    /// 从集群配置取出 peer id，调 `register_peer_observers`。
    /// 之后 Leader 侧可调 `cdc_manager.fan_out_changeset` 把变更推送到 peer。
    #[cfg(feature = "distributed")]
    pub fn wire_cdc_peer_observers(&self) -> PksResult<()> {
        let cdc = self.cdc_manager.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                "wire_cdc_peer_observers 需要 cdc_manager 已初始化".into(),
            )
        })?;
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                "wire_cdc_peer_observers 需要 distributed 运行时已初始化".into(),
            )
        })?;
        runtime.wire_cdc_peer_observers(cdc);
        Ok(())
    }

    /// 创建持久化数据库（自动加载向量索引 + entity 定义）
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path).build()?;
        // F8/F18: 恢复逻辑提取为 recover_from_disk，与 open_with_config 共用，
        // 杜绝「两条打开路径恢复行为不对等」。
        db.recover_from_disk()?;
        Ok(db)
    }

    /// plan36 S2：`open_path` 的 lazy 变体——`PaxBackend::open_path_lazy` 开库
    /// （数据块不驻留，扫描按需解压）+ 完整 `recover_from_disk`（entity_graph /
    /// 向量索引 / AUTO_ID）。注意 builder 直连工厂的调用方不会自动 recovery——
    /// entity_graph 为空时 DataFusion catalog 查不到任何表（SF=0.01 实测），
    /// 走本入口避免该坑。
    pub fn open_path_lazy(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path)
            .with_pax_lazy_open()
            .build()?;
        db.recover_from_disk()?;
        Ok(db)
    }

    /// 从持久化目录恢复向量索引 / entity_graph / storage 表注册 / AUTO_ID。
    ///
    /// F8/F18: `open_path` 与 `open_with_config` 共用此方法，保证两条打开路径的
    /// 恢复行为完全对等（此前 open_with_config 完全缺失恢复 → 表丢失、AUTO_ID 归零覆盖既有数据）。
    pub(crate) fn recover_from_disk(&self) -> PksResult<()> {
        // F9: load_vector_stores 内部失败现已记录日志，不阻塞启动
        #[cfg(feature = "vector-search")]
        vector_persist::load_vector_stores(&self.persist_dir, &self.executor);
        // BATCH-42-🔴-1：学习态恢复（宪法红线 4；失败保持冷启动不阻塞启动）
        learning_persist::load_learning_state(&self.persist_dir, &self.executor);
        // P4.R1: 恢复 entity_graph + storage 注册 + AUTO_ID（reopen 后表可查、id 不覆盖）
        crate::executor::entity_persist::load_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
            &self.relation_graph,
        )?;

        let path = match self.persist_dir.as_ref() {
            Some(p) => p.as_path(),
            None => return Ok(()),
        };

        // 🟡-2 修复：per-table auto_id 恢复。
        // 优先从持久化文件加载每张表的 max_id；文件不存在才 per-table 全表扫描。
        let auto_id_loaded = crate::executor::load_auto_id_from_file(&self.executor, path);
        if auto_id_loaded {
            tracing::debug!("从 auto_id.dat 恢复 per-table AUTO_ID");
        }

        let entities: Vec<_> = self
            .entity_graph
            .iter()
            .map(|e| e.value().clone())
            .collect();
        // CR-2026-09-08-P14d：分布式形态下 build 期恢复的 storage 层建表跳过——
        // self.storage 是 RemoteShardBackend（集群写），build 期集群尚未就绪
        //（多数派不可达）会 "未达多数派" 拒绝使 build 失败。schema 一致性由
        // DDL 的 Raft 复制语义保证；本节点 namespace 已在磁盘（Pax reopen 自恢复）。
        // entity_graph / AUTO_ID 恢复照常执行。
        #[cfg(feature = "distributed")]
        let distributed_skip_storage = self.distributed.is_some();
        #[cfg(not(feature = "distributed"))]
        let distributed_skip_storage = false;
        for e in &entities {
            if distributed_skip_storage {
                continue;
            }
            // F1: create_table 恢复时，Bitcask 后端对已注册表返回 ValidationError（正常恢复），
            // 此类错误容忍；其他真实错误（IO/损坏）必须传播，否则 entity_graph 有表而 storage 无注册。
            match self.storage.create_table(e) {
                Ok(()) => {}
                Err(crate::error::PksError::ValidationError(_)) => {} // 已注册，正常恢复路径
                Err(e) => return Err(e),
            }
            // 仅在 auto_id 文件未加载成功时，per-table 全表扫描取 max(id) 恢复该表计数器
            if !auto_id_loaded
                && let Ok(r) = self.execute(&DsqpRequest {
                    operation: crate::protocol::DsqpOperation::Select,
                    table: e.table_name.clone(),
                    ..Default::default()
                })
            {
                let table_max = r
                    .data
                    .iter()
                    .filter_map(|v| v.get("id").and_then(|x| x.as_i64()))
                    .map(|i| i as u64)
                    .max()
                    .unwrap_or(0);
                self.executor
                    .recover_auto_id_for_table(&e.table_name, table_max);
            }
        }
        // 如果文件不存在，用扫描结果持久化 per-table auto_id（下次启动走快路径）
        if !auto_id_loaded {
            // F10: 持久化失败不再静默吞掉 —— AUTO_ID 丢失会导致重启后覆盖既有数据。
            crate::executor::save_auto_id_to_file(&self.executor, path).map_err(|e| {
                crate::error::PksError::IoError(format!("failed to persist auto_id.dat: {}", e))
            })?;
        }
        Ok(())
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        PksDbBuilder::memory().with_engine("pax").build()
    }

    /// 创建表（注册实体）
    ///
    /// P4.R1：写入实例级 entity_graph + relation_graph，替代全局 registry。
    /// P4.R1 修复：同时持久化 entity_graph 到磁盘，reopen 时恢复。
    /// 查询某 (table, key) 是否注册了 TTL（委托 executor.ttl_manager；供集成测试/运维查询）
    pub fn has_ttl(&self, table: &str, key: i64) -> bool {
        self.executor.ttl_manager.has_ttl(table, key)
    }

    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        // Schema 变更锁：序列化 DDL 操作，防止并发 create/drop 导致
        // entity_graph 与 relation_graph 分歧（register_entity 是组合操作）。
        let _schema_guard = self.schema_lock.lock();
        // 硬化：表名路径遍历校验（在进入存储层前拦截）。
        // 表名会进入 format!("{}.pax", name) 等路径拼接（见 pax_backend/mod.rs），
        // 含 ../ 或 / 会跨目录读写。PaxBackend::create_table 有同等校验（defense-in-depth）。
        // 用 system 变体：白名单系统表（__mapping_templates/__migration_* 等
        // datafusion 内部 ensure 路径）放行精确表名，其余用户表同规则拒绝
        // `__`/`_pks_` 仿冒前缀——与 PaxBackend::create_table（backend_impl.rs）
        // 的 storage 层校验一致。DSQP 协议面无 CreateTable 操作，此入口仅
        // 内部代码可达，无外部占用系统表名风险。
        crate::protocol::validate::validate_table_name_system(&entity.table_name)?;

        // 自动注入系统全局标识列 _pks_uid（数据湖语义，对用户透明）。
        // 仅当 entity 未定义该字段，且 entity 已有用户业务字段时注入——避免空 entity
        //（如 CSV 导入的 LIMIT 0 schema 探测失败场景）被注入后只剩 _pks_uid，
        // 破坏 storage 层"空 field_names → 保留全部 HashMap 列"的兜底分支。
        // 详见 executor::uid。
        let mut entity = entity;
        let has_user_fields = entity.fields.iter().any(|f| !f.name.starts_with("_pks_"));
        if has_user_fields && !crate::executor::uid::entity_has_uid_field(&entity.fields) {
            entity.fields.push(crate::entity::field::FieldDef {
                name: crate::executor::uid::UID_FIELD.into(),
                field_type: crate::entity::field::FieldType::String,
                primary_key: false,
                nullable: true, // insert 时留空，后台异步回填
                ..Default::default()
            });
        }
        // 自动注入归属列 _pks_owner（默认行级安全）：hidden（不回显）+
        // zone_map（PAX 块级剪枝）。尾追加（bitcask V3 列序绑定，只加不插中）。
        // 内部表（`__` 前缀，审计/CDC 等）与空 entity 不注入。存量表不回填列
        // （由迁移 API 处理）——读侧按"表无归属列"三档语义处理。
        //
        // 客户端显式声明的 `_pks_owner` 列一律归一化为系统定义（defense-in-depth，
        // B9 的 protocol 层拒绝之外的兜底）：类型/zone_map/hidden/nullable 不受
        // 客户端控制——I64 列会让等值过滤失配、hidden=false 会回显系统列、
        // not-null 会违反 V3 短行"旧行新列位=Null"语义。
        if has_user_fields && !crate::auth::is_internal_table(&entity.table_name) {
            entity
                .fields
                .retain(|f| f.name != crate::auth::OWNER_FIELD);
            entity.fields.push(crate::auth::owner_field_def());
        }

        self.storage.create_table(&entity)?;
        // 实例级注册：entity_graph + relation_graph 同步更新
        crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity.clone());
        self.register_table_handle(entity.clone());
        self.executor.clear_plan_cache();
        // DDL 变更后联动失效所有缓存（结果缓存 + 过滤计划缓存）
        // F6: 迁移到实例级 cache_manager。
        // 🔴 键修正（2026-09-07 SLT eq_ineq_join 追踪）：缓存 mapping 键是
        // cache_table_key()（`{instance}::{table}` 命名空间，PUT 侧统一），
        // 裸表名与之不匹配 → DDL 后结果缓存永不失效，同名重建表读到旧 schema
        // 的缓存响应（DROP+CREATE 后 SELECT * 仍返回旧列集）。
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, entity.table_name));
        // 持久化 entity_graph 到磁盘（reopen 时恢复）
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        // 持久化 per-table AUTO_ID，避免下次启动全表扫描
        // F10: 持久化失败不再静默吞掉（原 let _ 会掩盖磁盘满/权限错误）。
        if let Some(ref dir) = self.persist_dir {
            crate::executor::save_auto_id_to_file(&self.executor, dir).map_err(|e| {
                crate::error::PksError::IoError(format!("failed to persist auto_id.dat: {}", e))
            })?;
        }
        // 🟡-1 修复：DDL 审计失败不阻塞建表，但需可观测（避免合规证据悄悄丢失）。
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "create_table",
                table: &entity.table_name,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %entity.table_name, "create_table 审计写入失败（合规证据丢失）");
        }
        Ok(())
    }

    /// 删除表（同时清理内存和持久化）
    ///
    /// P4.R1：删除 entity_graph 和 relation_graph 中的记录，
    /// 同时更新 entity_graph.json，reopen 后不会重现。
    pub fn drop_table(&self, table: &str) -> PksResult<()> {
        // Schema 变更锁：序列化 DDL 操作（与 create_table 互斥）。
        let _schema_guard = self.schema_lock.lock();
        // Bug 修复: 检查表是否存在，删除不存在的表应该返回错误
        if !self.entity_graph.contains_key(table) {
            return Err(crate::error::PksError::TableNotFound(table.to_string()));
        }
        // 不可变表保护（第三层防御）：__audit_log 等表禁止 DROP。
        // 第一层（validate_request）覆盖 DSQP DropTable；此层覆盖公共 API 与分布式回放。
        if crate::protocol::system_tables::is_immutable_table(table) {
            return Err(crate::error::PksError::PermissionDenied(format!(
                "表 '{}' 为不可变系统表（append-only），禁止 drop",
                table
            )));
        }

        // 删除 storage 中的表
        self.storage.drop_table(table)?;
        // 删除内存中的 entity 和 relation
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);
        self.remove_table_handle(table);
        self.executor.clear_plan_cache();
        // DDL 变更后联动失效所有缓存（结果缓存 + 过滤计划缓存）
        // F6: 迁移到实例级 cache_manager。
        // 🔴 键修正（同 create_table 处）：mapping 键带 instance 前缀，须用
        // cache_table_key 才能命中——裸表名失效全部 miss（缓存服务旧 schema）。
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        // 持久化更新后的 entity_graph（覆盖写入最新快照）
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        // 🟡-1 修复：DDL 审计失败不阻塞删表，但需可观测。
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "drop_table",
                table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %table, "drop_table 审计写入失败（合规证据丢失）");
        }
        Ok(())
    }

    /// 清空所有表的 schema（批量重置）
    ///
    /// 用途：
    /// - 测试 tearDown：测试结束后重置实例，避免 schema 残留污染下一个测试
    /// - 实例重置：运维场景下需要清空所有表定义重新初始化
    ///
    /// 注意：此操作不可逆，调用前必须确认不再需要这些 schema。
    /// 仅清理 schema 定义，不清理表数据（数据由 storage 层独立管理）。
    pub fn clear_all_schemas(&self) {
        // Schema 变更锁：序列化 DDL 操作（与 create/drop 互斥）。
        let _schema_guard = self.schema_lock.lock();
        // 清空内存注册表（entity_graph + relation_graph）
        // 清空内存注册表（entity_graph + relation_graph）
        // 不可变表保护（第三层防御）：保留 __audit_log 等不可变系统表的 schema 注册，
        // 否则 clear 后审计表在 entity_graph 中消失、无法被 Select（数据仍在但 schema 丢了）。
        let immutable: Vec<String> = self
            .entity_graph
            .iter()
            .map(|r| r.key().clone())
            .filter(|t| crate::protocol::system_tables::is_immutable_table(t))
            .collect();
        crate::entity::clear_entities(&self.entity_graph, &self.relation_graph);
        // 重建不可变系统表的 schema 注册（数据未动，仅 entity_graph 被清空）
        if !immutable.is_empty() {
            let storage = self.storage.clone();
            for t in &immutable {
                // 🟠-17a.1: 按表名动态取 entity def，而非硬编码 audit_log_entity_def()
                let entity = match t.as_str() {
                    "__audit_log" => crate::protocol::audit_table::audit_log_entity_def(),
                    other => {
                        tracing::warn!(
                            table = other,
                            "clear_all_schemas: 未知不可变系统表，跳过重建"
                        );
                        continue;
                    }
                };
                // 🟡-17a.2: create_table 失败不再静默吞
                if let Err(e) = storage.create_table(&entity) {
                    tracing::error!(error = %e, table = %t, "clear_all_schemas: 重建不可变系统表失败");
                }
                crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity);
            }
        }
        self.executor.clear_plan_cache();
        // 清空持久化的 schema 目录
        crate::executor::entity_persist::clear_entity_schemas(&self.persist_dir);
        let _ = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "clear_all_schemas",
                table: "*",
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        );
    }

    /// 执行 DSQP 请求
    pub fn execute(&self, request: &DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        self.executor.execute(request)
    }

    /// 批量执行 DSQP 请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<crate::protocol::DsqpResponse> {
        self.executor.execute_batch(requests)
    }

    /// 获取缓存统计
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        // F6: 迁移到实例级 cache_manager
        self.cache_manager.result_stats()
    }

    /// 查询审计日志（倒序，最新在前）。供运维/测试直接访问内置 `__audit_log` 表。
    ///
    /// `limit` 最多返回条数；`table_filter` 为 Some(t) 时只返回目标表相关记录。
    pub fn query_audit_log(
        &self,
        limit: usize,
        table_filter: Option<&str>,
    ) -> Vec<crate::protocol::audit_log::AuditEntry> {
        self.executor
            .audit_manager
            .query_audit_log(limit, table_filter)
    }

    /// 审计日志总条数（= `__audit_log` 表行数）。
    pub fn audit_log_count(&self) -> usize {
        self.executor.audit_manager.audit_log_count()
    }

    /// 诊断用：直接访问 storage 后端（仅供测试/运维排查）。
    #[doc(hidden)]
    pub fn storage_handle(&self) -> &Arc<dyn crate::storage::pks_backend::StorageBackend> {
        &self.storage
    }

    /// 诊断用：直接访问 entity_graph（仅供测试/运维排查）。
    #[doc(hidden)]
    pub fn entity_graph_handle(&self) -> &Arc<dashmap::DashMap<String, crate::entity::EntityDef>> {
        &self.entity_graph
    }

    /// 关系图句柄（plan31 2.3：ER 图页 /api/schema/relations 数据源；
    /// 与 entity_graph_handle 同为诊断/运维只读访问）。
    pub fn relation_graph(&self) -> &Arc<RelationGraph> {
        &self.relation_graph
    }

    /// 清空缓存
    pub fn clear_cache(&self) {
        // F6: 迁移到实例级 cache_manager
        self.cache_manager.clear_all();
    }

    /// 列出本实例已注册的所有实体表名（实例隔离，Plan 6 P6.R19）
    pub fn list_tables(&self) -> Vec<String> {
        self.entity_graph.iter().map(|r| r.key().clone()).collect()
    }

    /// 获取本实例已注册的实体定义（实例隔离，P4.R1）
    ///
    /// 返回 clone 而非 Ref，避免跨 PksDb 边界持有 DashMap 读锁。
    pub fn get_entity(&self, table: &str) -> Option<EntityDef> {
        self.entity_graph.get(table).map(|r| r.clone())
    }

    /// 表存在性快速判定（不 clone EntityDef）。
    /// CTAS 路由的 IF NOT EXISTS 前置短路依赖此门：必须在执行 AS SELECT
    /// **之前**判定，否则 range()/generate_series() 类表函数会在短路判定
    /// 前被整段物化，构成资源耗尽攻击面（DuckDB create_table_as_abort.test
    /// 实锤：range(10^16) 已存在表场景仍物化到冻结）。
    pub fn table_exists(&self, table: &str) -> bool {
        self.entity_graph.contains_key(table)
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 实例的 RoleRegistry（plan31 2.1 管理面用；与 executor/AuthzHook/
    /// state_machine 共享同一份）。
    pub fn role_registry(&self) -> Arc<crate::auth::rbac::RoleRegistry> {
        Arc::clone(&self.role_registry)
    }

    /// P1a 身份组：注册 agent→user 映射（超管专用，写穿内存注册表 +
    /// `__pks_identity_links` 系统表；upsert 语义，首次调用自动建表）。
    /// 语义详见 [`crate::auth::identity_group`] 模块文档。
    pub fn link_identity(&self, agent_id: &str, user_id: &str) -> PksResult<()> {
        crate::auth::identity_group::link_identity(
            self.storage().as_ref(),
            &self.entity_graph(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            user_id,
        )?;
        // 组变更影响全部受保护表的行可见性——精确值缓存按主体+表键控，
        // 不含组维度，必须整体失效（否则旧组结果被后续查询命中）。
        self.cache_manager.clear_results();
        Ok(())
    }

    /// P1a 身份组：解除映射（超管专用，内存 + 系统表行删除；幂等）。
    pub fn unlink_identity(&self, agent_id: &str) -> PksResult<()> {
        crate::auth::identity_group::unlink_identity(
            self.storage().as_ref(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// plan38 S2：设置 link 属性（超管 DML，写穿内存 + `__pks_identity_attrs`）。
    /// 保留键 validity_start/validity_end = 委派时间窗（Unix 秒）。
    pub fn set_identity_attr(
        &self,
        agent_id: &str,
        attr_key: &str,
        attr_value: &str,
    ) -> PksResult<()> {
        crate::auth::identity_group::set_identity_attr(
            self.storage().as_ref(),
            &self.entity_graph(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            attr_key,
            attr_value,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// plan38 S2：删除 link 属性（超管 DML；窗口删除 = 回到永久有效）。
    pub fn clear_identity_attr(&self, agent_id: &str, attr_key: &str) -> PksResult<()> {
        crate::auth::identity_group::clear_identity_attr(
            self.storage().as_ref(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            attr_key,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// 获取插件注册中心引用（Plan 6）
    pub fn registry(&self) -> Arc<PluginRegistry> {
        Arc::clone(&self.registry)
    }

    /// 获取实体注册表引用（供测试和 executor 共享）
    pub fn entity_graph(&self) -> Arc<dashmap::DashMap<String, EntityDef>> {
        Arc::clone(&self.entity_graph)
    }

    /// 尝试把 `table` 标记为"正在后台本地化"。返回 true 表示抢占成功（应由调用方
    /// spawn 复制任务），false 表示已有复制任务在进行（应跳过，防重复 spawn）。
    ///
    /// 配对 [`finish_localizing`] 在复制结束（成功/失败）后调用以释放标记。
    /// 标记存进程内存（非持久化）：进程重启后自然清空，无需恢复。
    pub fn try_start_localizing(&self, table: &str) -> bool {
        self.localizing.insert(table.to_string())
    }

    /// 释放 `table` 的"正在本地化"标记。复制任务结束（成功/失败）后必须调用。
    pub fn finish_localizing(&self, table: &str) {
        self.localizing.remove(table);
    }

    /// 手动刷盘（KV 刷盘 + 向量索引持久化）
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()?;
        #[cfg(feature = "vector-search")]
        vector_persist::save_vector_stores(&self.persist_dir, &self.executor)?;
        // BATCH-42-🔴-1：学习态与向量索引同窗口落盘（宪法红线 4）
        learning_persist::save_learning_state(&self.persist_dir, &self.executor);
        Ok(())
    }

    /// 备份数据库（KV 刷盘 + 向量索引快照导出）
    pub fn backup(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        // ── 故障注入点（plan41 #7 按新模块扩 failpoint）──
        // backup 持久化失败注入：验证调用方得 Err + 半截备份不留档
        //（restore 侧拒收不完整快照，见 restore_drill_tests 篡改拒收面）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("engine_backup", |_| {
            Err(crate::error::PksError::StorageError(
                "injected: engine backup failure".into(),
            ))
        });
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        // 工作项3：复用主执行器——backup/restore 此前新建空执行器，
        // 导致导出的向量索引/GSI 为空（ENGINE-001 数据正确性问题）。复用修正之。
        self.executor.execute(&request)
    }

    /// 从备份恢复数据库（向量索引重建）
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        // ── 故障注入点（plan41 #7）──
        // restore 失败注入：验证失败后库仍可服务（不半死状态）
        #[cfg(feature = "failpoints")]
        fail::fail_point!("engine_restore", |_| {
            Err(crate::error::PksError::StorageError(
                "injected: engine restore failure".into(),
            ))
        });
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        // 工作项3：复用主执行器——backup/restore 此前新建空执行器，
        // 导致导出的向量索引/GSI 为空（ENGINE-001 数据正确性问题）。复用修正之。
        self.executor.execute(&request)
    }

    /// D8：集群级备份——对每个 shard 的 Leader 调 create_snapshot，
    /// 收集所有 shard 快照到目录（serde_json 序列化 `shard_{id}.snap`）。
    ///
    /// 仅在分布式模式（启用 distributed feature 且已注入 runtime）下有效；
    /// 单机模式返回错误提示。
    #[cfg(feature = "distributed")]
    pub fn cluster_backup(&self, path: &str) -> PksResult<()> {
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                "cluster_backup 需要 distributed feature 且已初始化分布式运行时".into(),
            )
        })?;
        runtime.cluster_backup(std::path::Path::new(path))
    }

    /// D8：集群级恢复——从目录读各 shard 的快照并调 restore_snapshot。
    #[cfg(feature = "distributed")]
    pub fn cluster_restore(&self, path: &str) -> PksResult<()> {
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                "cluster_restore 需要 distributed feature 且已初始化分布式运行时".into(),
            )
        })?;
        runtime.cluster_restore(std::path::Path::new(path))
    }

    /// 异步执行 DSQP 请求（通过 spawn_blocking 避免阻塞 tokio 运行时）
    pub async fn execute_async(
        &self,
        request: DsqpRequest,
    ) -> PksResult<crate::protocol::DsqpResponse> {
        // 复用主执行器（self.executor）：避免每请求新建空执行器导致
        // plan_cache/gsi/metrics/vector_stores/text_indexes 等实例级状态跨请求丢失
        // （ENGINE-001）。所有可变状态已是 RwLock/Mutex，并发由锁保护。
        let executor = Arc::clone(&self.executor);
        // task-local 不随 spawn_blocking 传播（闭包跑在 blocking 线程池，无当前
        // task 上下文），闭包内 current() 会得 None——SQL→DSQP 直译路径的
        // 授权/RLS 将全部失明。spawn 前捕获快照，闭包内显式重建 scope
        // （含 AuthSnapshot，保持 SM9 freshness 语义）。
        let (principal, auth) = crate::auth::principal_context::capture();
        tokio::task::spawn_blocking(move || {
            crate::auth::principal_context::scope_with_auth_sync(principal, auth, || {
                executor.execute(&request)
            })
        })
        .await
            .unwrap_or_else(|e| {
                Err(crate::error::PksError::DatabaseError(format!(
                    "异步执行失败: {}",
                    e
                )))
            })
    }

    /// 异步批量执行（每个请求独立 spawn_blocking，真正并行）
    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut join_set = JoinSet::new();
        let total = requests.len();

        for (idx, req) in requests.into_iter().enumerate() {
            // 工作项3：复用主执行器，消除每请求新建空执行器导致的实例级状态丢失
            let executor = Arc::clone(&self.executor);
            // 同 execute_async：task-local 不随 spawn_blocking 传播，捕获快照重建
            // scope，保证批量路径的授权/RLS 与 HTTP 边界身份一致。
            let (principal, auth) = crate::auth::principal_context::capture();
            join_set.spawn_blocking(move || {
                // F12: 用 catch_unwind 捕获执行体 panic，保证失败项仍携带原始 idx。
                // 原实现若闭包 panic，JoinSet 返回 JoinError 会丢失 idx，
                // collect_batch_results 只能用 expected（=总数）作索引 →
                // 多失败项同索引，排序后丢结果、整体顺序错乱。
                let op_str = req.operation.to_string();
                let table_str = req.table.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::auth::principal_context::scope_with_auth_sync(
                        principal.clone(),
                        auth.clone(),
                        || executor.execute(&req),
                    )
                }));
                let resp = match result {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => Self::error_response(&req, e),
                    Err(panic_payload) => {
                        // panic 后用预先克隆的 op/table 构造错误响应（req 在闭包内被借用）。
                        let msg = panic_payload
                            .downcast_ref::<&'static str>()
                            .copied()
                            .map(String::from)
                            .or_else(|| panic_payload.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "unknown panic".to_string());
                        tracing::error!(
                            idx,
                            op = %op_str,
                            table = %table_str,
                            panic = %msg,
                            "F12: 批量执行任务 panic，已转为错误响应并保留原始 idx"
                        );
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: op_str,
                            table: table_str,
                            error: Some(format!("task panicked: {}", msg)),
                            error_code: None,
                            ..Default::default()
                        }
                    }
                };
                (idx, resp)
            });
        }

        Self::collect_batch_results(&mut join_set, total).await
    }

    /// 构建错误响应
    fn error_response(
        req: &DsqpRequest,
        e: crate::error::PksError,
    ) -> crate::protocol::DsqpResponse {
        crate::protocol::DsqpResponse {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: req.operation.to_string(),
            table: req.table.clone(),
            error: Some(e.to_string()),
            error_code: None,
            ..Default::default()
        }
    }

    /// 收集批量执行结果（按原始索引排序，记录 JoinError 而非静默丢弃）
    ///
    /// F12: 任务 panic 已在 spawn_blocking 闭包内被 catch_unwind 转为带 idx 的错误响应，
    /// 故此处的 Err(JoinError) 分支仅在运行时取消（如 shutdown）时触发——此时任务未执行、
    /// idx 不可恢复，只能以 expected（=总数）作占位索引排到末尾。
    async fn collect_batch_results(
        join_set: &mut JoinSet<(usize, crate::protocol::DsqpResponse)>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut indexed: Vec<(usize, crate::protocol::DsqpResponse)> = Vec::with_capacity(expected);

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => indexed.push(r),
                Err(e) => {
                    tracing::error!(error = %e, "批量执行任务被运行时取消（panic 已上游捕获）");
                    indexed.push((
                        expected,
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: "unknown".into(),
                            table: String::new(),
                            error: Some(format!("task execution error: {}", e)),
                            error_code: None,
                            ..Default::default()
                        },
                    ));
                }
            }
        }

        indexed.sort_by_key(|(idx, _)| *idx);
        indexed.into_iter().map(|(_, resp)| resp).collect()
    }

    /// 异步批量事务（原子性保证，全成功则提交，任一失败则回滚）
    pub async fn execute_batch_transaction_async(
        &self,
        batch: crate::protocol::DsqpBatchTransaction,
    ) -> PksResult<Vec<crate::protocol::DsqpResponse>> {
        // 工作项3：复用主执行器（含完整事务/saga 状态）
        let executor = Arc::clone(&self.executor);
        // 同 execute_async：task-local 不随 spawn_blocking 传播，捕获快照重建
        // scope，保证显式事务路径的授权/RLS 与 HTTP 边界身份一致（此前漏了
        // 这对捕获/重建，已认证用户的显式事务被闸门当匿名拒绝——
        // advanced_integration_tests::test_transaction_commit_integrity 抓到）。
        let (principal, auth) = crate::auth::principal_context::capture();
        tokio::task::spawn_blocking(move || {
            crate::auth::principal_context::scope_with_auth_sync(principal, auth, || {
                executor.execute_batch_transaction(&batch)
            })
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(format!(
                "异步事务执行失败: {}",
                e
            )))
        })
    }
}

impl Drop for PksDb {
    fn drop(&mut self) {
        // B56: flush 失败必须记录日志，防止运维无法感知静默丢数据
        if let Err(e) = self.flush() {
            tracing::error!(error = %e, "B56: PksDb drop flush 失败，可能丢数据");
        }
        // S-3 修复：关闭实例级TTL worker（B46：显式关闭后台线程）
        // GC worker / WAL 由 storage 内部管理，Arc 归零时自然 Drop
        self.ttl_manager.shutdown();
    }
}

// ─── 统一钩子 registry 构造（builder 与 open_with_config 共用） ──────────

/// 构造统一钩子 registry（前置链：权限→归属→新鲜度→审计→访问记录；附热区/值审计/CDC）。
/// distributed 关闭时适配器模块不编译，返回 None。
///
/// F1 修复提取为引擎层自由函数：PksDbBuilder.build 与 PksDb::open_with_config
/// 两条生产装配路径共用同一份钩子链（此前 open_with_config 建 hook_registry
/// 传 None——闸门对 config 打开的库静默失效，47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留的另一半）。
pub(crate) fn build_hook_registry(
    audit_manager: &Arc<crate::protocol::audit_log::AuditLogManager>,
    final_storage: &Arc<dyn StorageBackend>,
    role_registry: &Arc<crate::auth::RoleRegistry>,
    #[cfg(feature = "distributed")]
    cdc_manager: Option<&Arc<crate::distributed::cdc::DistributedCdcManager>>,
) -> Option<Arc<crate::hooks::HookRegistry>> {
    // distributed 关闭时适配器模块不编译（adapters/ 模块依赖
    // distributed::wal_hook::WalReplicationHook 等 distributed 内部件），钩子注册跳过。
    // （AckLevel 已下沉 pks_common::types，不再是此处 cfg 的原因——Plan34 破环#10。）
    #[cfg(not(feature = "distributed"))]
    {
        // 避免 unused 警告（参数仅在 distributed 路径引用）
        let _ = (audit_manager, final_storage, role_registry);
        None
    }
    #[cfg(feature = "distributed")]
    {
        use crate::auth::{AuditLogManagerLogger, WriteLogger};
        use crate::hooks::adapters::{
            AccessLogHook, AuditLeaderHook, AuditNodeHook, AuthzHook, FreshnessHook,
            IntentDefenseHook, OwnershipGateHook, StorageRowOwnerResolver,
        };
        let attached = audit_manager.clone();
        let logger: Arc<dyn WriteLogger> = Arc::new(AuditLogManagerLogger::new(attached.clone()));
        // 前置链顺序：权限（拒绝未授权）→ 归属（默认行级安全）→ 新鲜度（SM9 会话
        //   敏感操作窗口）→ 审计 → 访问记录。
        //   权限拒绝比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
        //   F1：AuthzHook 与 executor.authorize 共享同一 RoleRegistry 的
        //   RbacAuthorizer（单一权限事实源；此前 DenyAllAuthorizer 占位与
        //   executor 的 PUBLIC-allow 语义互相矛盾——匿名嵌入式写在 authorize
        //   放行后会被钩子二次拒绝）。
        //   FreshnessHook 无 task-local AuthSnapshot 时直接放行（API Key/嵌入式）。
        //   OwnershipGateHook：schema 有归属列的表在 WAL 前按行 owner 强制
        //   （Insert=新行放行+覆盖写校验 / Update-Delete=现有行匹配；
        //   off 档/内部表/超管 O(1) 跳过——决策见 owner_stamp::owner_read_decision）。
        let ownership = OwnershipGateHook::new(
            Arc::new(StorageRowOwnerResolver::new(Arc::clone(final_storage))),
            Arc::new({
                let s = Arc::clone(final_storage);
                move |table: &str| s.table_has_field(table, crate::auth::OWNER_FIELD)
            }),
        );
        let mut reg = crate::hooks::HookRegistry::new()
            .with(Arc::new(AuthzHook::new(Arc::new(
                crate::auth::rbac::RbacAuthorizer::new(Arc::clone(role_registry)),
            ))))
            .with(Arc::new(ownership))
            .with(Arc::new(FreshnessHook::new()))
            .with(Arc::new(AuditLeaderHook::new(vec![Arc::clone(&logger)])))
            .with(Arc::new(AuditNodeHook::new(vec![Arc::clone(&logger)])))
            .with(Arc::new(AccessLogHook::new(attached.clone())))
            // v1.6 S5：意图防线（enforce 档表缺放行戳直写拦截）。
            // 放链尾：权限/归属/新鲜度拒绝优先暴露。戳由 dispatch 意图闸门
            // 通过后同线程盖章（executor → leader_dml → run_before_gate 直调链），
            // SQL 直写/内部写入绕闸场景缺戳即拦（fail-closed）。
            .with(Arc::new(IntentDefenseHook::new(Arc::clone(final_storage))));
        reg = inject_value_hot_hooks(reg, &attached, final_storage);
        // plan24 P0b：JWT/OAuth 认证钩子——auth-oauth feature 门控（编译期
        // 关闭 = 不存在）。运行时默认也沉默（未配 JWKS 时
        // authenticate_credential 返回 None = oauth 面不介入既有认证链）。
        #[cfg(feature = "auth-oauth")]
        {
            use crate::hooks::adapters::JwtAuthHook;
            reg = reg.with(Arc::new(JwtAuthHook::new()));
        }
        // D9: CDC 钩子——cdc_enabled 时注册，复用 capture_old_new 投递真实 after 载荷。
        // 统一走 PksHook 管道，替代原 WAL 转换旁路（after 恒空的问题）。
        if let Some(cdc) = cdc_manager {
            use crate::hooks::adapters::CdcHook;
            reg = reg.with(Arc::new(CdcHook::new(
                Arc::clone(cdc),
                Arc::clone(final_storage),
            )));
        }
        // plan31 3.2：告警 webhook 钩子——PKS_ALERT_WEBHOOK_URL 设置即安装
        //（未设 = 不存在，插件语义）。阈值/窗口/冷却可选覆盖（_THRESHOLD/_WINDOW/
        // _COOLDOWN 秒），默认 10 次/60s 窗口/300s 冷却。
        if let Ok(url) = std::env::var("PKS_ALERT_WEBHOOK_URL")
            && !url.is_empty()
        {
            use crate::hooks::adapters::{AlertWebhookConfig, AlertWebhookHook};
            let cfg = AlertWebhookConfig {
                url,
                threshold: std::env::var("PKS_ALERT_WEBHOOK_THRESHOLD")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(10),
                window_secs: std::env::var("PKS_ALERT_WEBHOOK_WINDOW_SECS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(60),
                cooldown_secs: std::env::var("PKS_ALERT_WEBHOOK_COOLDOWN_SECS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(300),
            };
            tracing::info!(
                threshold = cfg.threshold,
                window_secs = cfg.window_secs,
                cooldown_secs = cfg.cooldown_secs,
                "alert webhook hook installed"
            );
            reg = reg.with(Arc::new(AlertWebhookHook::new(cfg)));
        }
        Some(Arc::new(reg))
    }
}

/// build_hook_registry 辅助：注入热区 + 值审计钩子（crypto-gm 与否顺序略异，原行为保持）。
#[cfg(feature = "distributed")]
fn inject_value_hot_hooks(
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

#[cfg(test)]
mod dual_engine_probe_tests;

#[cfg(test)]
mod engine_config_holder_tests;

#[cfg(test)]
mod engine_config_tests;

#[cfg(test)]
mod engine_entity_persist_tests;

#[cfg(test)]
mod ffx_engine_boundary_tests;

#[cfg(test)]
mod round16_ffx_engine_boundary_tests;

#[cfg(test)]
mod svfusion_engine_tests;

// plan41 #7：backup/restore 故障注入（fail-rs；仅 failpoints feature 下编译）
#[cfg(all(test, feature = "failpoints"))]
mod engine_backup_restore_failpoints_tests;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "round34_engine_boundary_tests.rs"]
mod round34_engine_boundary_tests;

#[cfg(test)]
mod engine_surface_tests {
    use super::*;

    #[test]
    fn open_memory_basic_surface() {
        let db = PksDb::open_memory().expect("内存库");
        #[cfg(feature = "distributed")]
        {
            assert!(!db.is_distributed(), "嵌入式形态非分布式");
            assert!(db.distributed().is_none());
        }
        let _ = &db;
    }

    #[cfg(feature = "distributed")]
    #[test]
    fn shard_ops_require_distributed() {
        let db = PksDb::open_memory().expect("内存库");
        assert!(db.split_shards(&["t".into()]).is_err(), "嵌入式拒 split");
        assert!(db.rebalance_shards(2, &["t".into()]).is_err());
        assert!(db.merge_shards(&["t".into()]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn sql_txn_registry_slot_same_lock() {
        let db = PksDb::open_memory().expect("内存库");
        // 两次访问返回同一 OnceLock 地址（访问器语义锁）
        let s1 = db.sql_txn_registry_slot() as *const _;
        let s2 = db.sql_txn_registry_slot() as *const _;
        assert_eq!(s1, s2);
    }
}
