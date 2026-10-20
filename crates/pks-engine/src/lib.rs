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
    /// plan64 切片3b：工作集类型面（TxnWorkspace/PendingWrite）跨 crate 导出，
    /// 供 pks-datafusion 的事务 overlay 消费。
    pub use pks_executor::write_buffer;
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
pub mod sequence;
/// plan64 切片5：ANALYZE 表级/列级统计注册表（table_stats.json 持久化）。
pub mod table_stats;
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
    /// 视图注册表（实例级，2026-09-29 补齐 CREATE VIEW 持久化）。
    ///
    /// 键 = 视图名，值 = 完整 `CREATE VIEW ... AS SELECT ...` 文本。
    /// 此前 CREATE VIEW 仅 DataFusion 会话内存级（重启即失，`entity_graph` 不知情）。
    /// 现存入本表并落 `views.json`，PksSessionContext 建会话时重注册进 DF catalog，
    /// 使其跨重启可见可查。与 entity_graph 同属 schema 元数据，受 schema_lock 保护。
    pub views: Arc<dashmap::DashMap<String, String>>,
    /// 触发器注册表（G-08 持久化子项）。
    ///
    /// 键 = 触发器名，值 = 完整 `CREATE TRIGGER ...` DDL 原文。
    /// 运行期真目录在 router 层（`TRIGGERS` 全局表，按 instance_id 隔离）；
    /// 本表是 DDL 文本的持久化镜像：CREATE/DROP TRIGGER、DROP TABLE 级联时
    /// 同步落 `triggers.json`，重启后由 router 首次 route 时重放 DDL 重注册。
    /// 与 views 同属 schema 元数据，受 schema_lock 保护。
    pub triggers: Arc<dashmap::DashMap<String, String>>,
    /// 生成列注册表（G-10 持久化子项）。
    ///
    /// 键 = 表名，值 = [(生成列名, 生成表达式文本)]。运行期真目录在 router 层
    /// （`GENERATED_COLUMNS` 全局表，按 instance_id 隔离）；本表是定义的持久化
    /// 镜像：CREATE TABLE 登记时同步落 `generated_columns.json`，重启后由
    /// router 首次 route 时重注册进运行期目录（纯内存操作，无需重放 DDL）。
    pub generated_columns: Arc<dashmap::DashMap<String, Vec<(String, String)>>>,
    /// SEQUENCE 注册表（#9 可编程性分期子项）：序列名 → 定义。
    /// 与 views 同属 schema 元数据，落 `sequences.json`，受 schema_lock 保护。
    pub sequences: Arc<dashmap::DashMap<String, crate::sequence::SequenceDef>>,
    /// 表级/列级统计（plan64 切片5：ANALYZE 语句）。ANALYZE 时点快照，
    /// 落 `table_stats.json`；消费方 = DF provider statistics() 列级填充。
    pub table_stats: Arc<crate::table_stats::TableStatsMap>,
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
    /// SQL schema 命名空间注册表槽（实例级，跨 HTTP 请求共享）。
    ///
    /// 让 `CREATE SCHEMA` / schema 限定名（`s.t`）在实例范围内一致可见——
    /// schema 是库级对象，不能随单个 router（连接）生命周期消失。
    /// 与 `sql_txn_registry_slot` 同款类型擦除（L4 ↛ L5）。
    #[cfg(feature = "datafusion-integration")]
    pub sql_schema_registry_slot: std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
    /// SQL 用户定义类型（DOMAIN / TYPE）注册表槽（实例级，跨 HTTP 请求共享）。
    ///
    /// `CREATE DOMAIN` / `CREATE TYPE` 是库级对象，不能随单个 router 消失。
    #[cfg(feature = "datafusion-integration")]
    pub sql_type_registry_slot: std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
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
    /// SQL 声明的 RLS 策略注册表（CREATE/DROP POLICY 落这里；RlsHook 经
    /// SqlRlsGate 读同一份实例。plan63 权限面收尾，2026-10-15）。
    pub sql_policy_registry: Arc<crate::auth::SqlPolicyRegistry>,
    /// 实例唯一 id（进程内单调递增，永不复用）。
    ///
    /// router 层静态目录（PROC_CATALOG / TRIGGERS / UDF_CATALOG / CURSORS /
    /// GENERATED_COLUMNS）以此为键做实例隔离。**不得用 Arc 指针地址**：指针
    /// 在实例 drop 后会被新分配复用，旧实例残留的目录条目（触发器/过程体里
    /// 的 `@a` 等未解析变量）会"幽灵复活"到不相干的新实例上——跨测试 `@a`
    /// 浮动红灯的根源。单调 id 从机制上消除复用。
    pub instance_id: u64,
}

/// PksDb 实例 id 分配器（进程内单调递增）。
static NEXT_INSTANCE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 取下一个实例 id（db_construct 构造点调用）。
pub fn next_instance_id() -> u64 {
    NEXT_INSTANCE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

// ===== 模块拆分（2026-09-26，自原 1507 行 lib.rs 拆出 impl 分族）=====
mod db_backup;
mod db_construct;
mod db_ddl;
mod db_distributed;
mod db_api;
mod db_async;
mod db_drop;
// plan64：文件级快照 AS OF（采集/时间旅行/清单）
mod db_snapshot;
pub(crate) use db_drop::build_hook_registry;

pub(crate) use db_api::*;
pub(crate) use db_async::*;
pub(crate) use db_backup::*;
pub(crate) use db_construct::*;
pub(crate) use db_ddl::*;
pub(crate) use db_distributed::*;
pub(crate) use db_snapshot::*;

