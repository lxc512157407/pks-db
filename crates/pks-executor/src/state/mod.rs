/// 执行器状态管理模块
///
/// 职责：
/// 1. DsqpExecutor 结构体定义（字段声明）
/// 2. 构造函数 new()
/// 3. 实例字段访问器方法
use crate::entity::{EntityDef, RelationGraph};
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpBatchTransaction, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::ChangeBus;
#[cfg(feature = "learned-index")]
use crate::storage::alt_index::AltIndexManager;
#[cfg(feature = "approx-query")]
use crate::storage::approx_query_cache::ApproxQueryCache;
#[cfg(feature = "fulltext")]
use crate::storage::bm25::TextPostingIndex;
use crate::storage::camal_tuner::CamalTuner;
use crate::storage::columnar_store::ColumnarManager;
#[cfg(feature = "graph")]
use crate::storage::graph_stream::GraphStreamIndex;
#[cfg(feature = "graph")]
use crate::storage::kg_reasoner::KgManager;
#[cfg(feature = "learned-index")]
use crate::storage::learned_index::AdaptiveRouter;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::text_dedup::TextDedupIndex;
#[cfg(feature = "vector-search")]
use crate::storage::vector::VectorStore;
use crate::storage::zset_view::ZSetView;
use dashmap::DashMap;
#[cfg(feature = "vector-search")]
use parking_lot::Mutex as PLMutex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// 执行器实例 ID 生成器（Plan 4：每个 DsqpExecutor 实例获得唯一 ID，隔离全局缓存命名空间）
// STATIC_OK: 原子实例ID计数器，线程安全递增
static EXECUTOR_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// DSQP 执行器 - 智能适配器
///
/// 设计目标：将全局静态变量转化为实例字段，支持多实例和测试隔离
pub struct DsqpExecutor {
    /// 存储后端接口（支持多引擎：Bitcask / PAX）
    pub(crate) storage: Arc<dyn StorageBackend>,
    /// 实体注册表（实例级隔离，Plan 4 P4.R1：替代全局 ENTITY_GRAPH）
    ///
    /// 由 PksDb 持有共享 `Arc<DashMap>`，所有衍生执行器（async/backup/restore）
    /// 通过 `with_entity_graph` 注入同一份引用，确保实例内一致、跨实例隔离。
    pub entity_graph: Arc<DashMap<String, EntityDef>>,
    /// 关系图实例（实例级隔离，Plan 4 P4.R1：替代全局 RELATION_GRAPH）
    ///
    /// 与 entity_graph 同源，由 PksDb 持有共享 Arc，所有衍生 executor 通过
    /// with_relation_graph 注入同一份引用，确保 JOIN 路径查询实例内一致。
    #[doc(hidden)]
    pub relation_graph: Arc<RelationGraph>,
    /// 实例级缓存命名空间 ID，隔离全局查询缓存中的同名表查询（Plan 4 多实例安全）
    #[doc(hidden)]
    pub instance_id: u64,
    /// 单次查询最大返回条数（防止内存溢出）
    #[doc(hidden)]
    pub max_limit: u64,
    /// 单次查询最大扫描行数（防止聚合炸弹 / CPU 耗尽 DoS）
    ///
    /// 与 max_limit 不同：max_limit 限制返回行数，但聚合查询（count/sum）
    /// 只返回 1 行却可能扫描全表。max_scan_rows 在 executor 层拦截超量扫描。
    #[doc(hidden)]
    pub max_scan_rows: u64,
    /// 向量存储实例映射 (table_name -> VectorStore)
    #[cfg(feature = "vector-search")]
    pub(crate) vector_stores: RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "vector-search"))]
    #[allow(dead_code)]
    pub(crate) vector_stores: (),
    /// 文本索引实例映射 (table_name -> TextPostingIndex)
    #[cfg(feature = "fulltext")]
    pub(crate) text_indexes: RwLock<HashMap<String, TextPostingIndex>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "fulltext"))]
    #[allow(dead_code)]
    pub(crate) text_indexes: (),
    /// 文本去重索引实例映射 (table_name -> TextDedupIndex)
    pub(crate) dedup_indexes: RwLock<HashMap<String, TextDedupIndex>>,
    /// 图流索引实例映射 (table_name -> GraphStreamIndex)
    #[cfg(feature = "graph")]
    pub(crate) graph_indexes: RwLock<HashMap<String, GraphStreamIndex>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "graph"))]
    #[allow(dead_code)]
    pub(crate) graph_indexes: (),
    /// 备选索引管理器
    #[cfg(feature = "learned-index")]
    pub(crate) alt_indexes: RwLock<AltIndexManager>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "learned-index"))]
    #[allow(dead_code)]
    pub(crate) alt_indexes: (),
    /// CAMAL 调优器实例映射 (table_name -> CamalTuner)
    pub(crate) camal_tuners: RwLock<HashMap<String, CamalTuner>>,
    /// 幂等缓存 (idempotency_key -> response)
    ///
    /// C1 修复：从无界 `RwLock<HashMap>` 替换为有界 moka `IdempotencyCache`
    ///（默认 1000 条 + 24h TTL + LRU 淘汰）。原 HashMap 无容量上限，在高频
    /// 幂等请求场景下会无限增长导致 OOM。
    pub(crate) idempotency_cache: Arc<crate::protocol::IdempotencyCache>,
    /// 索引重建读写锁
    pub(crate) index_rebuild_lock: RwLock<()>,
    /// 知识图谱管理器（共享 KG，kg_ops / kg_reasoning 读写）
    ///
    /// 修复双图漂移：KgManager 内部持有 Arc<RwLock<KnowledgeGraph>>，
    /// GraphRagEngine 通过 with_shared_kg() 注入同一个 Arc，两者共享同一份图数据。
    #[cfg(feature = "graph")]
    pub(crate) kg_graphs: RwLock<KgManager>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "graph"))]
    #[allow(dead_code)]
    pub(crate) kg_graphs: (),
    /// GraphRAG 引擎实例映射 (table_name -> GraphRagEngine)
    #[cfg(feature = "graph")]
    pub(crate) graph_rag_engines:
        RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "graph"))]
    #[allow(dead_code)]
    pub(crate) graph_rag_engines: (),
    /// 列存管理器
    pub(crate) columnar_tables: RwLock<ColumnarManager>,
    /// 自动嵌入管理器
    #[cfg(feature = "ai-native")]
    pub(crate) embed_manager: RwLock<crate::storage::auto_embed::AutoEmbedManager>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "ai-native"))]
    #[allow(dead_code)]
    pub(crate) embed_manager: (),
    /// 嵌入配置
    #[cfg(feature = "ai-native")]
    pub(crate) embed_config: RwLock<crate::storage::auto_embed::EmbedConfig>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "ai-native"))]
    #[allow(dead_code)]
    pub(crate) embed_config: (),
    /// 事务开始时间映射 (txn_id -> Instant)
    pub(crate) txn_start_times: RwLock<HashMap<String, std::time::Instant>>,
    /// plan61 P1.1：会话默认隔离级（SET TRANSACTION ISOLATION LEVEL 落点）。
    /// begin 时继承进 Transaction；事务内 SET 覆写该值影响下次 begin。
    /// RwLock 而非 AtomicU8——三值枚举，原子表达反而绕。
    /// 默认 RR：与 OCC first-committer-wins 无条件校验的历史语义对齐。
    pub(crate) default_isolation_level: RwLock<pks_common::backend_utils::IsolationLevel>,
    /// 已终结事务登记（txn_id -> finalize 时刻）——plan41 §11.20 幂等契约恢复：
    /// COMMIT 成功/失败清理后登记，二次 COMMIT 据此区分"已终结"（幂等成功）
    /// 与"从未开始"（拒绝）。TTL 扫描顺带清理防泄漏。
    pub(crate) txn_finalized: RwLock<HashMap<String, std::time::Instant>>,
    /// DiskANN indices mapped by table name — S-3: instance-ized from global static
    #[cfg(feature = "vector-search")]
    pub(crate) diskann_indices: RwLock<HashMap<String, crate::storage::diskann::DiskAnnIndex>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "vector-search"))]
    #[allow(dead_code)]
    pub(crate) diskann_indices: (),
    /// 实例级学习状态（Plan 4 Phase 3：TransQL 引擎 + WorkloadTuner）
    #[cfg(feature = "vector-search")]
    pub(crate) learning_state: super::learning::TableLearningState,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "vector-search"))]
    #[allow(dead_code)]
    pub(crate) learning_state: (),
    /// 实例级增强监控系统（Plan 10：替换基础 PksMetrics，提供百分位/健康度/日志）
    ///
    /// 通过 execute() 入口/出口埋点记录，避免侵入各操作处理器。
    /// 多实例隔离：每个 DsqpExecutor 持有独立 MonitoringSystem，不共享全局状态。
    pub metrics: crate::monitoring::MonitoringSystem,
    /// B81: 实例级查询计划缓存（替代全局 PLAN_CACHE_VALUE）
    pub(crate) plan_cache: Arc<crate::cache::PlanCache<Value>>,
    /// 下一代 Region 架构：后端无关的 RegionManager 视图（供 planner_core / gc_worker 使用）。
    ///
    /// None = 未启用 region 裁剪（回退到全表扫描）。
    /// Some = 从 bitcask::RegionManager 转换而来的只读快照，每次 schema 变更时重建。
    pub(crate) region_mgr: Option<Arc<crate::storage::region::RegionManager>>,
    /// F6: 实例级结果缓存 + 过滤计划缓存（替代全局 QUERY_CACHE / FILTER_PLAN_CACHE）。
    /// 由 PksDb 注入同一份 Arc，确保主执行器与衍生执行器（async/backup/restore）共享缓存。
    pub(crate) cache_manager: Arc<crate::cache::CacheManager>,
    /// B81: 实例级全局二级索引（替代全局 GSI）
    pub(crate) gsi: parking_lot::RwLock<crate::storage::secondary_index::GlobalSecondaryIndex>,
    /// #3 索引 MVP：SQL `CREATE INDEX` 的惰性内存哈希索引（实例级隔离）。
    ///
    /// 元数据权威存储于 `EntityDef.indexes`（随 schema 持久化）；此处仅持构建后的
    /// 内存倒排表，写即失效、惰性重建，保证查询走索引点查且正确性不降级。
    pub(crate) sql_indexes: crate::sql_index::SqlIndexStore,
    /// B126: 实例级观察者系统（替代全局 observer statics）
    pub observers: Arc<crate::storage::observer::ObserverSystem>,
    /// Phase 4: CDC 变更数据捕获管理器（None = 未启用 CDC）
    #[cfg(feature = "distributed")]
    pub(crate) cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    #[cfg(not(feature = "distributed"))]
    #[allow(dead_code)]
    pub(crate) cdc_manager: (),
    /// M13: 实例级 LAI 自适应路由器，替代全局 ADAPTIVE_ROUTER。
    #[cfg(feature = "learned-index")]
    pub(crate) adaptive_router: RwLock<AdaptiveRouter>,
    #[cfg(not(feature = "learned-index"))]
    #[allow(dead_code)]
    pub(crate) adaptive_router: (),
    /// M13: 实例级变更广播总线，替代全局 CHANGE_BUS。
    pub(crate) change_bus: Arc<ChangeBus>,
    /// 实例级近似查询缓存（替代全局静态 approx_cache）
    #[cfg(feature = "approx-query")]
    pub(crate) approx_cache: ApproxQueryCache,
    #[cfg(not(feature = "approx-query"))]
    #[allow(dead_code)]
    pub(crate) approx_cache: (),
    /// W5: 实例级 DBSP Z-set 增量物化视图（替代全局 VIEWS static）
    pub(crate) zset_view: RwLock<ZSetView>,
    /// Saga 事务日志目录（实例级隔离）
    ///
    /// None 时回退到 current_dir（兼容旧行为）。
    /// PksDb::from_components 会注入 persist_dir，
    /// 避免多实例/多测试共享同一个 saga_journal.jsonl 导致日志损坏。
    #[doc(hidden)]
    pub saga_journal_dir: Option<std::path::PathBuf>,
    /// 实例持久化目录（引擎层 persist_dir 注入）。
    /// admin 通道建表等"executor 侧发起的 schema 变更"据此落盘
    /// entity graph——此前 executor 拿不到持久目录，admin 建的表在
    /// 持久实例重开后 schema 丢失（catalog 在、verify 报 TableNotFound）。
    pub(crate) persist_dir: Option<std::path::PathBuf>,
    /// A50: 实例级沙箱注册表（替代全局 SANDBOX static）
    #[doc(hidden)]
    pub sandbox: std::sync::Mutex<crate::storage::sandbox::SandboxRegistry>,
    /// A57/A58: 实例级国密加密守卫（替代全局 CRYPTO_GUARD static）
    /// from_env() 返回 Option<CryptoGuard>，None 表示未启用加密
    ///
    /// crypto-gm 关闭时 CryptoGuard 不编译，该字段退化为 `Option<()>` 占位
    /// （永远为 None，完整性哈希路径跳过）。
    #[cfg(feature = "crypto-gm")]
    pub crypto_guard: std::sync::Mutex<Option<crate::storage::crypto_guard::CryptoGuard>>,
    #[cfg(not(feature = "crypto-gm"))]
    pub crypto_guard: std::sync::Mutex<Option<()>>,
    /// A58: 最近一次 SM3 完整性哈希（实例级隔离）
    pub(crate) last_integrity_hash: std::sync::RwLock<[u8; 32]>,
    /// 钩子注册中心（🔴-17.6/18.116：将 HookRegistry 接入 dispatch 路径，
    /// 使 AuthzHook/AccessLogHook 等钩子在非分布式模式下生效）。
    ///
    /// `None` = 未注册钩子（默认，零开销）；
    /// `Some` = execute_dispatch 在 authorize 后调 run_before_gate / run_on_access。
    pub hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
    /// 权限系统（Plan 23 S23.0）：可选授权器。
    ///
    /// `None` = 未启用（默认，非破坏，等价现有行为——所有请求放行，仅沙箱生效）。
    /// `Some` = 启用授权：`dispatch.rs:56` 在 `check_sandbox` 后调用 `authorize`。
    ///
    /// 注入方式：`DsqpExecutor::with_authorizer(...)`。嵌入式无 auth，不注入；
    /// HTTP/gRPC 边界（S23.0 收尾）由 `PksDbBuilder` 从 `[auth]` 配置构造并注入。
    pub(crate) authorizer: Option<Arc<dyn crate::auth::Authorizer>>,
    /// S-3 修复：实例级TTL管理器（替代全局静态TTL）
    pub ttl_manager: Arc<crate::storage::ttl::TtlManager>,
    /// D1：实例级审计日志管理器（替代全局 GLOBAL_AUDIT_MANAGER，消除多实例审计串扰）。
    /// 内部已自带 RwLock，外层只 Arc 共享。PksDb 注入同一份，确保衍生执行器审计一致。
    pub audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
    /// L2 行级安全（RLS）配置：哪些表启用多租户行过滤。
    /// 默认空（不启用）。由 builder/config 注入；executor 的 extract_table_filters 自动应用。
    pub(crate) rls_config: crate::auth::RlsConfig,
    /// L2 列级安全（Column-Level Security）策略：按角色控制可见列。
    /// 默认空（不启用，所有列对所有角色可见）。由 builder/config 注入；
    /// executor 的 SELECT 响应构建路径自动应用（移除不可见列）。
    pub(crate) column_security: crate::auth::ColumnSecurity,
    /// 自适应缓存查询追踪器：记录查询模式（表+操作+命中/未命中），生成缓存策略推荐。
    /// 在 dispatch_post 的 finalize_response 中被喂入数据（SELECT/DML 均记录）。
    /// recommend() 可通过 admin API 暴露为只读咨询。
    pub query_tracker: parking_lot::Mutex<crate::storage::adaptive_cache::QueryTracker>,
    /// D3：实例级物化视图管理器（替代全局 GLOBAL_VIEW_MANAGER，消除多实例视图定义/数据串扰）。
    /// 内部已自带 Arc<RwLock>，外层只 Arc 共享。
    #[cfg(feature = "mat-view")]
    pub(crate) view_manager: Arc<crate::storage::materialized_view::MaterializedViewManager>,
    #[cfg(not(feature = "mat-view"))]
    #[allow(dead_code)]
    pub(crate) view_manager: (),
    /// D3：实例级 CAMAL 调优参数缓存（替代全局 GLOBAL_CAMAL_CACHE）。
    /// 经 StorageBackend::set_camal_cache 注入到 bitcask PksEngine/RegionManager，与存储层共享同一份。
    pub(crate) camal_cache: Arc<crate::storage::camal_tuner::CamalParamsCache>,
    /// v5.0：统一索引插件入口（R-Tree 走这里；HNSW/DiskANN 后续迁移）
    ///（唯一读取方 spatial_ops 在 spatial feature 门下）
    #[cfg(feature = "spatial")]
    pub(crate) index_plugins: RwLock<HashMap<String, Arc<dyn crate::plugin::IndexPlugin>>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "spatial"))]
    #[allow(dead_code)]
    pub(crate) index_plugins: (),
    /// v5.0：已构建的索引实例（key = "table::field", value = 类型擦除的索引）
    ///（读取方 spatial_ops / drop_table 级联清理均在 spatial feature 门下）
    #[cfg(feature = "spatial")]
    pub(crate) built_indices: RwLock<HashMap<String, Box<dyn std::any::Any + Send + Sync>>>,
    /// feature 关闭时的占位字段（构造初始化为 `()`，无读取方）
    #[cfg(not(feature = "spatial"))]
    #[allow(dead_code)]
    pub(crate) built_indices: (),
    /// 并发隔离基础设施：per-table 事务感知写锁（PK TOCTOU + 脏读 2PL 复用）。
    ///
    /// 由 PksDb 持有共享 `Arc<DashMap>`，所有衍生执行器（async/backup/restore）
    /// 通过 `with_table_locks` 注入同一份引用，确保跨执行器锁一致（否则锁不住
    /// 并发写）。见 `table_lock.rs` 说明为何不直接用 `parking_lot::RwLock`。
    pub(crate) table_locks: Arc<DashMap<String, Arc<crate::table_lock::TxnTableLock>>>,
    /// 并发隔离基础设施：per-table 单调递增版本号（结果缓存 fencing）。
    ///
    /// 每次 DML apply 后 `fetch_add(1)`；SELECT 在读存储前后比对版本，不一致则
    /// 放弃缓存写入（防缓存中毒）。同样由 PksDb 持有共享 Arc 注入衍生执行器。
    pub(crate) table_generations: Arc<DashMap<String, Arc<AtomicU64>>>,
    /// 显式事务持有的表写锁集合（txn_id → 该事务已持锁的表写锁 guards）。
    ///
    /// 写操作 acquire 时追加，commit/rollback 时整体 drop 释放。guard 为
    /// `Send + 'static`，可安全存此 DashMap 跨线程/跨请求 move。
    pub(crate) txn_write_guards:
        parking_lot::Mutex<HashMap<String, Vec<crate::table_lock::TableWriteGuard>>>,
    /// 事务已持写锁的表名集合（txn_id → {table}）。与 `txn_write_guards` 配合：
    /// guards 持锁，此集合做重入/自跳过判断（guards 内无表名）。
    pub(crate) held_write_tables: RwLock<HashMap<String, std::collections::HashSet<String>>>,
    /// plan61 P1.1：wait-for 死锁检测边表（waiter_txn → 正在等待的表）。
    /// `acquire_write_lock` 阻塞**前**登记、拿到锁/失败后摘除；`check_wait_cycle`
    /// 沿 holder 链走环：A 等 T（B 持）→ B 等 U（A 持）即死锁——
    /// 立即返回 Deadlock 错误，不等 5s 超时。显式事务专用（自动提交无等锁身份）。
    pub(crate) wait_for: dashmap::DashMap<String, String>,
    /// D6: 集群扩缩容调度器（None = 未启用）。dispatch_post 在 DML 成功后调 inc_requests。
    #[cfg(feature = "distributed")]
    pub(crate) cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    #[cfg(not(feature = "distributed"))]
    #[allow(dead_code)]
    pub(crate) cluster_scaler: (),
    /// plan64 切片6c（只读副本形态）：只读模式标志——true 时 dispatch 入口
    /// 拒绝全部写操作族（INSERT/UPDATE/DELETE/DDL/事务/管线等），只放行
    /// 读面（Select/VectorSearch/TextSearch/Metrics/Explain…）。
    /// 由 `PksDb::open_readonly` 构造后置位（AtomicBool，运行期不可逆）。
    pub(crate) read_only: std::sync::atomic::AtomicBool,
    /// 事务私有工作集（OCC 写延迟 + 快照隔离）：txn_id → 该事务的工作集。
    ///
    /// 显式事务的写操作缓冲在 pending 里（不写存储），读操作建快照（防不可重复读）。
    /// COMMIT 时取出 pending 逐条刷盘；ROLLBACK 直接清空（存储零改动）。
    /// 自动提交（无 txn_id）不走工作集，直接读写存储（行为不变）。
    pub(crate) txn_workspace:
        parking_lot::Mutex<HashMap<String, crate::write_buffer::TxnWorkspace>>,
    /// B-8：事务保存点栈（子事务）。txn_id → 栈顶在后的保存点列表。
    ///
    /// 每个保存点是一份**内存工作集**（`TxnWorkspace`）的克隆快照——保存点
    /// 只回滚"未提交写缓冲"，不碰存储层事务（`storage.begin` 由外层
    /// BEGIN/COMMIT/ROLLBACK 掌管）。`ROLLBACK TO SAVEPOINT` 把工作集恢复为该
    /// 快照；`RELEASE SAVEPOINT` 弹栈（连同其后所有保存点一并销毁，符合 PG
    /// 嵌套语义）。栈空 / 事务未激活 → 操作被清晰拒绝（fail-closed）。
    pub(crate) txn_savepoints:
        parking_lot::Mutex<HashMap<String, Vec<crate::transaction::Savepoint>>>,
    /// 🟡-2 修复：per-table 自增 ID 计数器（替代全局 `static AUTO_ID`）。
    ///
    /// **背景**：原全局 `AUTO_ID: AtomicU64` 让所有表共享一个计数器空间，
    /// 导致：(1) recover_from_disk 必须 scan 全库取全局 max；(2) 分布式多 shard
    /// 各自进程 static 互不可见，跨 shard 的 id 实际已会冲突（全局唯一由 `_pks_uid`
    /// 承担，`id` 只需 per-table 唯一）。
    ///
    /// **设计**：`table_name → AtomicU64`。insert 时按表 fetch_add。
    /// 全局唯一性由 `_pks_uid`（node + counter + epoch_ms）保证，`id` 只管物理定位。
    pub(crate) auto_id_table: Arc<DashMap<String, AtomicU64>>,
    /// 实例级 txn_id 计数器（替代进程级 `static TXN_ID_COUNTER`）。
    ///
    /// 非分布式模式下 `next_txn_id()` 使用此字段；分布式模式由 HLC 接管。
    pub(crate) txn_id_counter: AtomicU64,
    /// Plan37 S1：意图闸门（token 仓 + 审批器 + 策略编排）。
    pub(crate) intent_gate: crate::intent_gate::IntentGate,
    /// Plan37 S1：策略查询缓存（系统表 → 内存，5s 新鲜度）。
    pub(crate) intent_policy_store: crate::intent_gate::policy::IntentPolicyStore,
    /// v1.6 S3：admin 双通道开关（DSQP Admin + MCP admin 工具）。
    pub admin_enabled: bool,
}

// ===== 模块拆分（2026-09-26，自原 1783 行单文件按族拆出）=====
// 表锁/世代/缓存失效族
mod state_locks;
// 事务工作缓冲（workspace）族
mod state_workspace;
// 批量执行/事务族
mod state_batch;
// 只读访问器族（各索引/管理器句柄）
mod state_accessors;
// builder 链式配置族
mod state_builders;
// ID/缓存键/实体族
mod state_ids;
mod state_new;

#[cfg(test)]
mod state_builder_more_tests;
#[cfg(test)]
mod state_infra_tests;
#[cfg(test)]
#[path = "tests_1769.rs"]
mod state_cov_shim;
