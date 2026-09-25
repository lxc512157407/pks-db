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
    pub(crate) table_locks: Arc<DashMap<String, Arc<super::table_lock::TxnTableLock>>>,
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
        parking_lot::Mutex<HashMap<String, Vec<super::table_lock::TableWriteGuard>>>,
    /// 事务已持写锁的表名集合（txn_id → {table}）。与 `txn_write_guards` 配合：
    /// guards 持锁，此集合做重入/自跳过判断（guards 内无表名）。
    pub(crate) held_write_tables: RwLock<HashMap<String, std::collections::HashSet<String>>>,
    /// D6: 集群扩缩容调度器（None = 未启用）。dispatch_post 在 DML 成功后调 inc_requests。
    #[cfg(feature = "distributed")]
    pub(crate) cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    #[cfg(not(feature = "distributed"))]
    #[allow(dead_code)]
    pub(crate) cluster_scaler: (),
    /// 事务私有工作集（OCC 写延迟 + 快照隔离）：txn_id → 该事务的工作集。
    ///
    /// 显式事务的写操作缓冲在 pending 里（不写存储），读操作建快照（防不可重复读）。
    /// COMMIT 时取出 pending 逐条刷盘；ROLLBACK 直接清空（存储零改动）。
    /// 自动提交（无 txn_id）不走工作集，直接读写存储（行为不变）。
    pub(crate) txn_workspace:
        parking_lot::Mutex<HashMap<String, super::write_buffer::TxnWorkspace>>,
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

impl DsqpExecutor {
    /// 创建新的执行器实例
    ///
    /// # Panics
    ///
    /// crypto-gm feature 启用且 `CryptoGuard::from_env()` 返回 Err 时 panic
    /// （B2 策略：加密配置非法禁止静默降级为禁用态——fail-fast 优于带病运行）。
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        let storage_for_policy = Arc::clone(&storage);
        Self {
            storage,
            entity_graph: Arc::new(DashMap::new()),
            relation_graph: Arc::new(RelationGraph::new()),
            instance_id: EXECUTOR_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            max_limit: 10_000,
            // 单次查询最多扫描 100 万行（覆盖合理聚合场景，挡住全表扫描 DoS）
            max_scan_rows: 1_000_000,
            vector_stores: {
                #[cfg(feature = "vector-search")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            text_indexes: {
                #[cfg(feature = "fulltext")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "fulltext"))]
                {
                    
                }
            },
            dedup_indexes: RwLock::new(HashMap::new()),
            graph_indexes: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            alt_indexes: {
                #[cfg(feature = "learned-index")]
                {
                    RwLock::new(AltIndexManager::new())
                }
                #[cfg(not(feature = "learned-index"))]
                {
                    
                }
            },
            camal_tuners: RwLock::new(HashMap::new()),
            idempotency_cache: Arc::new(crate::protocol::IdempotencyCache::with_defaults()),
            index_rebuild_lock: RwLock::new(()),
            kg_graphs: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(KgManager::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            graph_rag_engines: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            columnar_tables: RwLock::new(ColumnarManager::new()),
            embed_manager: {
                #[cfg(feature = "ai-native")]
                {
                    RwLock::new(crate::storage::auto_embed::AutoEmbedManager::new_dummy(256))
                }
                #[cfg(not(feature = "ai-native"))]
                {
                    
                }
            },
            embed_config: {
                #[cfg(feature = "ai-native")]
                {
                    RwLock::new(crate::storage::auto_embed::EmbedConfig::default())
                }
                #[cfg(not(feature = "ai-native"))]
                {
                    
                }
            },
            txn_start_times: RwLock::new(HashMap::new()),
            txn_finalized: RwLock::new(HashMap::new()),
            diskann_indices: {
                #[cfg(feature = "vector-search")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            learning_state: {
                #[cfg(feature = "vector-search")]
                {
                    super::learning::TableLearningState::new()
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            metrics: crate::monitoring::MonitoringSystem::new(
                crate::monitoring::MonitoringConfig {
                    enable_logging: false,
                    ..Default::default()
                },
            ),
            plan_cache: Arc::new(crate::cache::PlanCache::new(512)),
            // 下一代 Region 架构：默认 None，PksDb 注入 bitcask 转换后的 RegionManager
            region_mgr: None,
            // F6: 默认创建独立 CacheManager；PksDb 会通过 with_cache_manager 注入共享实例。
            cache_manager: Arc::new(crate::cache::CacheManager::with_defaults()),
            gsi: parking_lot::RwLock::new(
                crate::storage::secondary_index::GlobalSecondaryIndex::new(),
            ),
            observers: Arc::new(crate::storage::observer::ObserverSystem::new()),
            adaptive_router: {
                #[cfg(feature = "learned-index")]
                {
                    RwLock::new(AdaptiveRouter::new())
                }
                #[cfg(not(feature = "learned-index"))]
                {
                    
                }
            },
            change_bus: ChangeBus::new(),
            approx_cache: {
                #[cfg(feature = "approx-query")]
                {
                    ApproxQueryCache::new()
                }
                #[cfg(not(feature = "approx-query"))]
                {
                    
                }
            },
            zset_view: RwLock::new(ZSetView::new()),
            saga_journal_dir: None,
            persist_dir: None,
            sandbox: std::sync::Mutex::new(crate::storage::sandbox::SandboxRegistry::new()),
            crypto_guard: std::sync::Mutex::new({
                // fail-fast：见 DsqpExecutor::new 的 # Panics 说明
                #[cfg(feature = "crypto-gm")]
                {
                    #[allow(clippy::expect_used)] // B2 拍板：加密配置非法须 fail-fast，禁止静默降级
                    crate::storage::crypto_guard::CryptoGuard::from_env()
                        .expect("B2: invalid CryptoGuard configuration; silent degradation to disabled state is forbidden")
                }
                #[cfg(not(feature = "crypto-gm"))]
                {
                    None
                }
            }),
            last_integrity_hash: std::sync::RwLock::new([0u8; 32]),
            hook_registry: None,
            // Plan 23 S23.0：默认未启用授权（非破坏）；HTTP/gRPC 边界通过 with_authorizer 注入
            authorizer: None,
            // S-3 修复：默认创建独立TtlManager；PksDb会通过with_ttl_manager注入共享实例
            ttl_manager: Arc::new(crate::storage::ttl::TtlManager::new()),
            // D1：默认独立 AuditLogManager；PksDb 通过 with_audit_manager 注入共享实例
            audit_manager: Arc::new(crate::protocol::audit_log::AuditLogManager::new()),
            // L2 RLS：默认空配置（不启用）；builder/config 通过 with_rls_config 注入
            rls_config: crate::auth::RlsConfig::new(),
            // L2 列级安全：默认空策略（不启用，所有列对所有角色可见）
            column_security: crate::auth::ColumnSecurity::permissive(),
            // 自适应缓存追踪器：默认空，dispatch_post 自动喂入查询模式数据
            query_tracker: parking_lot::Mutex::new(
                crate::storage::adaptive_cache::QueryTracker::new(),
            ),
            // D3：默认独立 MaterializedViewManager；PksDb 通过 with_view_manager 注入共享实例
            view_manager: {
                #[cfg(feature = "mat-view")]
                {
                    Arc::new(crate::storage::materialized_view::MaterializedViewManager::new())
                }
                #[cfg(not(feature = "mat-view"))]
                {
                    
                }
            },
            // D3：默认独立 CamalParamsCache；PksDb 通过 with_camal_cache 注入并同步到存储层
            camal_cache: Arc::new(crate::storage::camal_tuner::CamalParamsCache::new()),
            // v5.0：初始化空的索引插件表（R-Tree 由 PksDb 注入或按需注册）
            #[cfg(feature = "spatial")]
            index_plugins: RwLock::new(HashMap::new()),
            #[cfg(feature = "spatial")]
            built_indices: RwLock::new(HashMap::new()),
            #[cfg(not(feature = "spatial"))]
            index_plugins: (),
            #[cfg(not(feature = "spatial"))]
            built_indices: (),
            // 并发隔离基础设施：默认独立实例；PksDb 通过 with_table_locks/
            // with_table_generations 注入共享 Arc，确保衍生 executor 锁一致。
            table_locks: Arc::new(DashMap::new()),
            table_generations: Arc::new(DashMap::new()),
            txn_write_guards: parking_lot::Mutex::new(HashMap::new()),
            held_write_tables: RwLock::new(HashMap::new()),
            txn_workspace: parking_lot::Mutex::new(HashMap::new()),
            cdc_manager: {
                #[cfg(feature = "distributed")]
                {
                    None
                }
                #[cfg(not(feature = "distributed"))]
                {
                    
                }
            },
            cluster_scaler: {
                #[cfg(feature = "distributed")]
                {
                    None
                }
                #[cfg(not(feature = "distributed"))]
                {
                    
                }
            },
            // 🟡-2: per-table auto_id 计数器初始化为空（首次使用时按需创建）
            auto_id_table: Arc::new(DashMap::new()),
            // TXN_ID_COUNTER 迁移：实例级 txn_id 计数器，替代进程级 static。
            // 非分布式模式下 next_txn_id() 使用此字段；分布式模式由 HLC 接管。
            txn_id_counter: AtomicU64::new(1),
            // Plan37 S1：意图闸门默认实例（零配置；S3 admin 双通道可换 verifier）。
            intent_gate: crate::intent_gate::IntentGate::new(),
            // Plan37 S1：策略查询缓存（共享 storage；get 对表不存在等退化）。
            intent_policy_store: crate::intent_gate::policy::IntentPolicyStore::new(storage_for_policy),
            // v1.6 S3：admin 双通道开关（默认 false；由 PksDb::from_components 设置）。
            admin_enabled: false,
        }
    }

    /// 生成下一个全局 txn_id（实例方法，Plan 4 Phase 2：替代进程级 TXN_ID_COUNTER）。
    ///
    /// - 分布式模式且 HLC 已初始化：使用 HLC 时钟（plans/分布式.md §三-3.4）
    /// - 其他情况：使用实例级 AtomicU64 计数器（单实例内单调递增，零开销）
    pub(crate) fn next_txn_id(&self) -> u64 {
        #[cfg(feature = "distributed")]
        if let Some(hlc) = crate::executor::DISTRIBUTED_HLC.get() {
            return hlc.now().encode();
        }
        self.txn_id_counter.fetch_add(1, Ordering::SeqCst)
    }

    /// 注入共享实体注册表（构造器模式，Plan 4 P4.R1 实例隔离）
    ///
    /// PksDb 持有唯一的 `entity_graph`，所有通过 `new()` 衍生的执行器
    /// （backup / restore / async 路径）必须调用此方法绑定同一份引用，
    /// 否则该执行器将使用自带的空注册表，导致 `verify_entity_table` 全部失败。
    pub fn with_entity_graph(mut self, entity_graph: Arc<DashMap<String, EntityDef>>) -> Self {
        self.entity_graph = entity_graph;
        self
    }

    /// 注入共享关系图实例（构造器模式，Plan 4 P4.R1 实例隔离）
    pub fn with_relation_graph(mut self, relation_graph: Arc<RelationGraph>) -> Self {
        self.relation_graph = relation_graph;
        self
    }

    /// v1.6 S3：注入 admin 双通道开关（DSQP Admin + MCP admin 工具）。
    pub fn with_admin_enabled(mut self, enabled: bool) -> Self {
        self.admin_enabled = enabled;
        self
    }

    /// 注入共享 CacheManager（构造器模式，F6 实例级缓存隔离）
    ///
    /// PksDb 持有唯一的 `CacheManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则结果缓存不共享、DDL 失效跨执行器漏失效。
    pub fn with_cache_manager(mut self, cache_manager: Arc<crate::cache::CacheManager>) -> Self {
        self.cache_manager = cache_manager;
        self
    }

    /// 注入共享TtlManager（构造器模式，S-3 实例级TTL隔离）
    ///
    /// PksDb 持有唯一的 `TtlManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则TTL状态不共享、过期清理不一致。
    pub fn with_ttl_manager(mut self, ttl_manager: Arc<crate::storage::ttl::TtlManager>) -> Self {
        self.ttl_manager = ttl_manager;
        self
    }

    /// 注入共享 AuditLogManager（构造器模式，D1 实例级审计隔离）
    ///
    /// PksDb 持有唯一的 `AuditLogManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则审计日志跨执行器不共享、多实例串扰。
    pub fn with_audit_manager(
        mut self,
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
    ) -> Self {
        self.audit_manager = audit_manager;
        self
    }

    /// 注入 RLS 配置（构造器模式）。启用后 executor 的 extract_table_filters
    /// 自动按当前 Principal.tenant_id 注入行过滤条件，越权（传别人 tenant_id）拒绝。
    pub fn with_rls_config(mut self, config: crate::auth::RlsConfig) -> Self {
        self.rls_config = config;
        self
    }

    /// 注入列级安全策略（构造器模式）。启用后 executor 的 SELECT 响应自动
    /// 按当前 Principal 角色移除不可见列（等保/GDPR 场景）。
    ///
    /// plan40 RLS 读侧迁出：策略经 `ColumnSecurityHook`（on_result）生效，
    /// select 主路径不再直调 `filter_response`。非空策略时若无 registry
    /// 则就地建一个（仅挂本钩子）；空策略跳过注册（零成本等价）。
    pub fn with_column_security(mut self, security: crate::auth::ColumnSecurity) -> Self {
        if !security.is_permissive() {
            let hook = std::sync::Arc::new(
                crate::column_security_hook::ColumnSecurityHook::new(security.clone()),
            );
            match self.hook_registry.take() {
                Some(reg) => {
                    reg.register(hook);
                    self.hook_registry = Some(reg);
                }
                None => {
                    let reg = std::sync::Arc::new(crate::hooks::HookRegistry::new());
                    reg.register(hook);
                    self.hook_registry = Some(reg);
                }
            }
        }
        self.column_security = security;
        self
    }

    /// 注入授权器（构造器模式，Plan 23 S23.0）
    ///
    /// `None`（默认）= 未启用授权，所有请求放行（仅沙箱生效，向后兼容）。
    /// HTTP/gRPC 边界从 `[auth]` 配置构造授权器（如基于 `RoleRegistry` 的
    /// `RbacAuthorizer`，P1 实现）并注入。嵌入式无 auth，不调用此方法。
    pub fn with_authorizer(mut self, authorizer: Arc<dyn crate::auth::Authorizer>) -> Self {
        self.authorizer = Some(authorizer);
        self
    }

    /// 注入钩子注册中心（🔴-17.6/18.116：将 HookRegistry 接入 dispatch 路径）
    ///
    /// 不调用此方法 = 不注册钩子（默认，零开销）。
    /// PksDbBuilder 从 [hooks] 配置构造并注入，使 AuthzHook/AccessLogHook 等
    /// 在非分布式模式下也能生效。
    ///
    /// plan40 RLS 读侧迁出：已注入非空列安全策略时，本钩子随 registry
    /// 一起补挂（覆盖"先 with_column_security 后 with_hook_registry"的
    /// 装配序——彼时 registry 尚未到位，钩子只能挂起待补）。
    pub fn with_hook_registry(mut self, registry: Arc<crate::hooks::HookRegistry>) -> Self {
        if !self.column_security.is_permissive()
            && !registry.names().contains(&"column_security")
        {
            registry.register(std::sync::Arc::new(
                crate::column_security_hook::ColumnSecurityHook::new(self.column_security.clone()),
            ));
        }
        self.hook_registry = Some(registry);
        self
    }

    /// 注入共享 MaterializedViewManager（构造器模式，D3 实例级物化视图隔离）
    #[cfg(feature = "mat-view")]
    pub fn with_view_manager(
        mut self,
        view_manager: Arc<crate::storage::materialized_view::MaterializedViewManager>,
    ) -> Self {
        self.view_manager = view_manager;
        self
    }

    /// 注入共享 CamalParamsCache（构造器模式，D3 实例级 CAMAL 隔离）
    pub fn with_camal_cache(
        mut self,
        camal_cache: Arc<crate::storage::camal_tuner::CamalParamsCache>,
    ) -> Self {
        self.camal_cache = camal_cache;
        self
    }

    /// 注入 Saga 日志目录（构造器模式，实例级隔离）
    ///
    /// 测试隔离加固：journal 文件名含 instance_id，多 executor 共享同一
    /// 目录（如测试按 thread id 命名目录）时本实例的 saga 不会读到其他
    /// 实例遗留的 pending 条目。
    pub fn with_saga_journal_dir(mut self, dir: std::path::PathBuf) -> Self {
        let dir = dir.join(format!("inst_{}", self.instance_id));
        let _ = std::fs::create_dir_all(&dir);
        self.saga_journal_dir = Some(dir);
        self
    }

    /// 注入 Saga 日志目录（Option 版本，None 时保持默认）
    pub fn with_saga_journal_dir_opt(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.saga_journal_dir = dir;
        self
    }

    /// 注入实例持久化目录（引擎层 persist_dir；admin 建表落盘 entity graph 用）
    pub fn with_persist_dir(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.persist_dir = dir;
        self
    }

    /// 注入共享表锁 map（并发隔离基础设施，跨执行器锁一致）。
    ///
    /// PksDb 持有唯一的 `table_locks`，所有衍生执行器（async/backup/restore）
    /// 必须绑定同一份 Arc，否则并发写在跨执行器时不互斥，PK TOCTOU 与脏读修复
    /// 失效。见 `table_lock.rs`。
    pub fn with_table_locks(
        mut self,
        table_locks: Arc<DashMap<String, Arc<super::table_lock::TxnTableLock>>>,
    ) -> Self {
        self.table_locks = table_locks;
        self
    }

    /// 注入共享表版本号 map（结果缓存 fencing）。
    pub fn with_table_generations(
        mut self,
        table_generations: Arc<DashMap<String, Arc<AtomicU64>>>,
    ) -> Self {
        self.table_generations = table_generations;
        self
    }

    /// 注入 RegionManager 视图（下一代架构 Breaking Change 入口）。
    ///
    /// None = 不启用 region 裁剪（回退全表扫描）。
    /// Some = 从 bitcask::RegionManager 转换而来的只读快照，
    /// 供 planner_core::plan() 做 ZoneMap/Bloom 裁剪。
    pub fn with_region_manager(
        mut self,
        region_mgr: Option<Arc<crate::storage::region::RegionManager>>,
    ) -> Self {
        self.region_mgr = region_mgr;
        self
    }

    /// 🟡-2: 为指定表获取下一个 auto_id（per-table 计数器）。
    ///
    /// 首次为某表调用时，自动创建从 1 开始的计数器。
    /// 与全局 `_pks_uid` 独立：`_pks_uid` 管全局唯一（数据湖语义），
    /// `id` 管物理定位（单表内唯一即可）。
    pub fn next_auto_id(&self, table: &str) -> u64 {
        let entry = self
            .auto_id_table
            .entry(table.to_string())
            .or_insert_with(|| AtomicU64::new(1));
        entry.fetch_add(1, Ordering::SeqCst)
    }

    /// 🟡-2: 为指定表恢复 auto_id 计数器（recover_from_disk 调用）。
    ///
    /// 将指定表的计数器推过已存在最大 id + 1，避免重启后 id 冲突覆盖。
    pub fn recover_auto_id_for_table(&self, table: &str, max_existing: u64) {
        let entry = self
            .auto_id_table
            .entry(table.to_string())
            .or_insert_with(|| AtomicU64::new(1));
        entry.fetch_max(max_existing.saturating_add(1), Ordering::SeqCst);
    }

    /// 注入 CDC 管理器（构造器模式，Phase 4 变更数据捕获）
    #[cfg(feature = "distributed")]
    pub fn with_cdc_manager(
        mut self,
        cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    ) -> Self {
        self.cdc_manager = cdc_manager;
        self
    }

    /// 生成实例级表缓存键，隔离全局查询缓存中的同名表（Plan 4 多实例安全）
    ///
    /// 格式：`{instance_id}::{table}`，确保不同 DsqpExecutor 实例的同名表缓存互不污染。
    pub(crate) fn cache_table_key(&self, table: &str) -> String {
        format!("{}::{}", self.instance_id, table)
    }

    // ── 并发隔离基础设施辅助方法（PK TOCTOU / 脏读 2PL / 缓存 fencing 复用）──

    /// 表锁等待超时。多表事务死锁防护：超时则 abort 返回 `Deadlock`。
    pub(crate) const TABLE_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    /// 取得某表的写锁 guard（显式事务：持久持有到 COMMIT/ROLLBACK；自动提交：语句级）。
    ///
    /// **重入处理**：若该事务已持此表写锁（见 `txn_write_guards`），返回 None 表示
    /// 调用方无需再持锁（已在事务范围内）。否则返回 `Some(guard)`，调用方对自动提交
    /// 场景让 guard 离开作用域即释放；显式事务场景应经 `store_write_guard` 持久化。
    pub fn acquire_write_lock(
        &self,
        table: &str,
        txn_id: Option<&str>,
    ) -> Result<Option<super::table_lock::TableWriteGuard>, PksError> {
        // 重入检查：显式事务已持此表写锁则跳过
        if let Some(tid) = txn_id
            && self.holds_write_lock(tid, table)
        {
            return Ok(None);
        }
        let lock = self
            .table_locks
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(super::table_lock::TxnTableLock::new()))
            .clone();
        let guard = lock
            .try_write_for(txn_id, Self::TABLE_LOCK_TIMEOUT)
            .map_err(|_| PksError::DatabaseError("timed out waiting for table write lock (possible deadlock)".into()))?;
        // 显式事务：持久持有到 commit/rollback
        if let Some(tid) = txn_id {
            self.store_write_guard(tid.to_string(), table.to_string(), guard);
            Ok(None)
        } else {
            // 自动提交：语句级，调用方持有 guard 到作用域结束
            Ok(Some(guard))
        }
    }

    /// 取得某表的读锁 guard（语句级，自跳过：本事务持写锁则返回 None 表示无需再锁）。
    pub(crate) fn acquire_read_lock(
        &self,
        table: &str,
        txn_id: Option<&str>,
    ) -> Result<Option<super::table_lock::TableReadGuard>, PksError> {
        // 自跳过：本事务已持写锁，无需再取读锁（write-through 天然 read-your-writes）
        if let Some(tid) = txn_id
            && self.holds_write_lock(tid, table)
        {
            return Ok(None);
        }
        let lock = self
            .table_locks
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(super::table_lock::TxnTableLock::new()))
            .clone();
        // BATCH10-🟡-2: try_read_for 参数顺序为 (Duration, Option<&str>)。
        // 在 OCC 工作集语义下，读锁恒成功（不阻塞），timeout 仅保留 API 对称性，
        // 不生效。详见 table_lock.rs try_read_for 文档。
        let guard = lock
            .try_read_for(Self::TABLE_LOCK_TIMEOUT, txn_id)
            .map_err(|_| PksError::DatabaseError("timed out waiting for table read lock (possible deadlock)".into()))?;
        Ok(Some(guard))
    }

    /// 该事务是否已持某表写锁（重入/自跳过判断）。
    pub(crate) fn holds_write_lock(&self, txn_id: &str, table: &str) -> bool {
        // 注：guard 仅持有 lock Arc 与 txn_id，无表名字段。改用通过 txn_write_guards
        // 的 guard 计数判断"是否持任意写锁"过于粗糙，故采用独立的 table→txn 标记。
        // 为避免重复记账，此处依赖 acquire 时既追加 guard 又维护 held_write_tables。
        self.held_write_tables_for(txn_id)
            .map(|tables| tables.contains(table))
            .unwrap_or(false)
    }

    /// 持久化写锁 guard 到事务范围（显式事务，commit/rollback 时由 release_* 释放）。
    fn store_write_guard(
        &self,
        txn_id: String,
        table: String,
        guard: super::table_lock::TableWriteGuard,
    ) {
        let mut guards = self.txn_write_guards.lock();
        guards.entry(txn_id.clone()).or_default().push(guard);
        drop(guards);
        // 同时维护重入/自跳过标记
        self.mark_held_write_table(&txn_id, &table);
    }

    /// 释放某事务持有的所有表写锁（COMMIT/ROLLBACK 调用）。
    pub(crate) fn release_all_write_locks(&self, txn_id: &str) {
        let mut guards = self.txn_write_guards.lock();
        if let Some(vec) = guards.remove(txn_id) {
            drop(vec); // 逐个 guard drop 触发 release_write + notify
        }
        drop(guards);
        self.unmark_held_write_tables(txn_id);
    }

    /// 记录某事务已持某表写锁（与 store_write_guard 配合维护重入判断标记）。
    /// CR-2026-09-06-A5：expect(中毒) 改 into_inner 恢复——本临界区仅
    /// HashMap insert/remove，无不变量需修复；连锁 panic 会让事务子系统整体不可用。
    pub(crate) fn mark_held_write_table(&self, txn_id: &str, table: &str) {
        // 写锁表名记录复用 txn_write_guards 的旁路 HashMap：为避免在 guard 内塞表名，
        // 用独立的 held 集合。此处用 DashMap 风格的事务→表集合。
        let mut held = self
            .held_write_tables
            .write()
            .unwrap_or_else(|e| e.into_inner());
        held.entry(txn_id.to_string())
            .or_default()
            .insert(table.to_string());
    }

    /// 移除某事务的"已持写锁表"记录（COMMIT/ROLLBACK 调用，与 release 配合）。
    pub(crate) fn unmark_held_write_tables(&self, txn_id: &str) {
        let mut held = self
            .held_write_tables
            .write()
            .unwrap_or_else(|e| e.into_inner());
        held.remove(txn_id);
    }

    /// 查询某事务已持写锁的表集合（克隆）。
    fn held_write_tables_for(&self, txn_id: &str) -> Option<std::collections::HashSet<String>> {
        let held = self
            .held_write_tables
            .read()
            .unwrap_or_else(|e| e.into_inner());
        held.get(txn_id).cloned()
    }

    /// 读取某表当前版本号（缓存 fencing）。无记录视为 0。
    pub(crate) fn read_generation(&self, table: &str) -> u64 {
        self.table_generations
            .get(table)
            .map(|g| g.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// 推进某表版本号（DML apply 后调用），返回新版本。
    /// Phase 3c ②：对外暴露供 router DF fallback 写路径调用（DSQP 路径经
    /// dispatch_post 的写后失效，DF 路径绕过了它——不 bump 则写前预热的
    /// 同文 SELECT 命中陈旧缓存）。
    pub fn bump_generation(&self, table: &str) -> u64 {
        let g = self
            .table_generations
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .clone();
        g.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Phase 3c ② 完整版：DF 通道 DML 后完整失效（cache_manager + approx + generation）。
    /// 覆盖 DSQP 写后失效的三板斧——router DF fallback 路径绕过它，需手动调用。
    pub fn invalidate_table_external(&self, table: &str) {
        // exact cache
        self.cache_manager
            .invalidate_table(&self.cache_table_key(table));
        // approx cache
        #[cfg(feature = "approx-query")]
        {
            self.approx_cache.invalidate_table(table);
        }
        // fencing generation
        self.bump_generation(table);
    }

    // ── OCC 工作集辅助方法 ──────────────────────────────────────────

    /// 缓冲一条 Insert 到显式事务的工作集。
    ///
    /// **归属盖章（语句期语义：归属 = 会话操作者）**：入工作集前盖章——
    /// COMMIT 时 flush 不再改值（审计 New Value 与落盘值一致）。盖章失败
    /// （超管垃圾代写值）向上传播拒绝。
    pub(crate) fn buffer_insert(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        mut values: HashMap<String, Value>,
        ttl_secs: Option<u64>,
    ) -> crate::error::PksResult<()> {
        if crate::auth::has_owner_field(
            &self
                .get_entity(table)
                .map(|e| e.fields.clone())
                .unwrap_or_default(),
        ) && let Some(p) = crate::auth::current_principal()
        {
            crate::auth::stamp_insert_row(&mut values, &p)?;
        }
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        tw.table_mut(table).pending.insert(
            key,
            super::write_buffer::PendingWrite::Insert {
                key,
                values,
                ttl_secs,
            },
        );
        Ok(())
    }

    /// 缓冲一条 Update 到显式事务的工作集。
    ///
    /// **归属防偷渡（B7）**：Update 永不改归属列——SET 里出现的 `_pks_owner`
    /// 剥离；put_mode 整行替换在 flush 时以原行 owner 强制覆写（见 persist 路径）。
    /// 2026-09-15 修复：合并 pending 而非覆盖——防止数据丢失。
    /// 若同 key 已有 pending Insert，Update 叠加到 Insert values（patch）或替换
    /// （put），刷盘走 Insert 语义正确落盘。若已有 pending Update，合并 values
    /// （多次 patch update 累积字段，不覆盖导致丢字段）。
    pub(crate) fn buffer_update(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        mut values: HashMap<String, Value>,
        put_mode: bool,
    ) {
        crate::auth::strip_owner_from_update(&mut values);
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        let tw = tw.table_mut(table);
        // 合并 pending 而非覆盖：防同 key 已缓冲 INSERT 被覆盖致数据丢失
        let entry = tw.pending.entry(key);
        match entry {
            std::collections::hash_map::Entry::Occupied(occupied) => {
                use super::write_buffer::PendingWrite;
                match occupied.into_mut() {
                    // 已缓冲 INSERT：叠加 Update values 到 INSERT（patch 合并 / put 替换）
                    PendingWrite::Insert { values: ins_vals, .. } => {
                        if put_mode {
                            *ins_vals = values; // put 整行替换
                        } else {
                            // patch 语义：Update 字段覆盖 INSERT 同名字段
                            for (k, v) in values {
                                ins_vals.insert(k, v);
                            }
                        }
                        // TTL 保留原 INSERT 的（put_mode 替换 values 不带 ttl）
                    }
                    // 已缓冲 UPDATE：合并 values（多次 patch 累积；put 替换整行）
                    PendingWrite::Update { values: upd_vals, put_mode: prev_put, .. } => {
                        if put_mode {
                            *upd_vals = values;
                            *prev_put = true;
                        } else {
                            // patch 叠加：无论前次是 put 还是 patch，都累加字段
                            for (k, v) in values {
                                upd_vals.insert(k, v);
                            }
                            // put_mode 保持不变：前 put 后 patch 仍是 put 语义
                        }
                    }
                    // 已缓冲 DELETE：忽略（行已删，Update 匹配不到；匹配到也已删）
                    PendingWrite::Delete { .. } => {}
                }
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                vacant.insert(super::write_buffer::PendingWrite::Update {
                    key,
                    values,
                    put_mode,
                });
            }
        }
    }

    /// 缓冲一条 Delete 到显式事务的工作集。
    pub(crate) fn buffer_delete(&self, txn_id: &str, table: &str, key: i64) {
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        tw.table_mut(table)
            .pending
            .insert(key, super::write_buffer::PendingWrite::Delete { key });
    }

    /// 检查某 key 是否已被本事务的工作集标记为已存在（pending Insert/Update）。
    /// 用于 PK 重复检查：如果该事务自己已经 Insert 了这个 key，再 Insert 是重复。
    pub(crate) fn workspace_has_pending_insert(&self, txn_id: &str, table: &str, key: i64) -> bool {
        let ws = self.txn_workspace.lock();
        ws.get(txn_id)
            .and_then(|t| t.table(table))
            .map(|tw| {
                matches!(
                    tw.pending.get(&key),
                    Some(super::write_buffer::PendingWrite::Insert { .. })
                )
            })
            .unwrap_or(false)
    }

    /// 检查某 key 是否已被本事务删除（pending Delete）。
    #[allow(dead_code)] // 与 workspace_is_insert 对称的读侧助手（读路径暂不消费 pending 删除）
    pub(crate) fn workspace_is_deleted(&self, txn_id: &str, table: &str, key: i64) -> bool {
        let ws = self.txn_workspace.lock();
        ws.get(txn_id)
            .and_then(|t| t.table(table))
            .map(|tw| tw.is_deleted(key))
            .unwrap_or(false)
    }

    /// 取出某事务的完整工作集（COMMIT 刷盘用），从 executor 移除。
    pub(crate) fn take_workspace(&self, txn_id: &str) -> Option<super::write_buffer::TxnWorkspace> {
        self.txn_workspace.lock().remove(txn_id)
    }

    /// 只读查看某事务的工作集（不移除）——COMMIT 前重过闸门用（扫描 #3）：
    /// 闸门拒绝时事务保持活跃（workspace 未取走），用户可 ROLLBACK，不丢缓冲。
    pub(crate) fn peek_workspace(&self, txn_id: &str) -> Option<super::write_buffer::TxnWorkspace> {
        self.txn_workspace.lock().get(txn_id).cloned()
    }

    /// 批量写闸门：整批 (op, table, key) 一次过 `run_before_gate_many`。
    ///
    /// # 用途（P0 修复 扫描 #6/#3）
    ///
    /// dispatch 入口对批量操作（ColumnarInsert/BulkInsert）只做表级检查
    /// （`req.key=None → key=0`，行级 RLS 拿不到真实行主键）。落盘前调用
    /// 本方法，用**真实行主键**整批过门——表级 O(1) 短路 + 行级 O(批)。
    ///
    /// # 性能契约
    ///
    /// - 未注册 registry → 零开销直接放行（嵌入式默认）。
    /// - 注册后：1 次 hook 调用（不是 N 次），内部 AllowAll/DenyAll O(1) 短路。
    /// - entries 构造是 O(批) 栈分配，与批量写自身的成本同阶，无额外放大。
    pub(crate) fn gate_batch_writes(
        &self,
        op: crate::storage::wal::WalOpType,
        table: &str,
        keys: &[i64],
    ) -> crate::error::PksResult<()> {
        let Some(reg) = self.hook_registry.as_ref() else {
            return Ok(());
        };
        let entries: Vec<crate::storage::wal::WalEntry> = keys
            .iter()
            .map(|&k| {
                crate::storage::wal::WalEntry::new(
                    crate::storage::wal::WalLsn(0),
                    crate::storage::wal::TxnId(0),
                    crate::storage::wal::WalLsn(0),
                    op,
                    table.to_string(),
                    k,
                    vec![],
                )
            })
            .collect();
        match reg.run_before_gate_many(&entries) {
            Some(Err(e)) => Err(e),
            Some(Ok(())) => Ok(()),
            None => Ok(()),
        }
    }

    /// 注入集群扩缩容调度器（构造器模式，D6）。
    #[cfg(feature = "distributed")]
    pub fn with_cluster_scaler(
        mut self,
        scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    ) -> Self {
        self.cluster_scaler = scaler;
        self
    }

    #[doc(hidden)]
    pub fn get_entity(
        &self,
        table: &str,
    ) -> Option<dashmap::mapref::one::Ref<'_, String, EntityDef>> {
        self.entity_graph.get(table)
    }

    /// 批量执行多个请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                    ..Default::default()
                })
            })
            .collect()
    }

    /// 批量事务执行（F4：接入真实 KV 层原子性）
    ///
    /// 复用 storage 的 begin/commit/rollback + 事务快照机制：服务端生成 txn_id
    /// （M7：防伪造），给每个 op 注入 `via["transaction_id"]`，executor 写路径会
    /// 自动调 `_with_txn(..., Some(txn_id))`，快照归属该事务。任一失败 → rollback
    /// 恢复 KV 数据；全部成功 → commit。
    ///
    /// **已知限制（预存，交互式事务 execute_rollback 同样存在）**：二级索引 / 向量 /
    /// 文本 / dedup / graph 索引不在存储快照回滚范围内，仅 KV 行可保证原子。
    /// 涉及这些索引的批量若中途失败，KV 行回滚但索引可能残留不一致。
    #[allow(clippy::cognitive_complexity)]
    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        // F4: 服务端生成 txn_id，登记开始时间
        let txn_id = {
            let id = self.next_txn_id();
            format!("txn_batch_{}", id)
        };

        // Phase 2: 扫描操作，提取 (table, key) 用于 2PC 检测
        let mut all_ops: Vec<(String, i64)> = Vec::with_capacity(batch.operations.len());
        for op in &batch.operations {
            all_ops.push((op.table.clone(), op.get_primary_key()));
        }

        // Phase 2: 检测是否需要跨分片 2PC
        let needs_2pc = self.check_needs_two_phase(&all_ops)?;

        if needs_2pc {
            // ─── 跨分片 2PC 路径 ─────────────────────────────────────────────
            // 三步时序：
            //   1. prepare_two_phase：并行向所有分片参与者发送 Prepare（打开事务）
            //   2. 逐条 execute DML：通过 RemoteShardBackend 自动路由到目标分片
            //   3. commit_two_phase / rollback_two_phase：向所有参与者发送最终决定
            //
            // 与单分片路径的区别：单分片用 storage.commit()，跨分片用
            // TwoPhaseCoordinator 并行 commit/rollback 所有分片。

            // 1. Prepare 阶段（并行向所有分片发送 Prepare）
            self.storage.prepare_two_phase(&txn_id, &all_ops)?;

            // 登记事务开始时间（prepare 成功后才登记，避免 in-doubt 事务泄漏）
            self.txn_start_times()
                .write()
                .map_err(|e| {
                    PksError::TransactionError(format!(
                        "failed to acquire transaction-timesheet lock (2PC prepare): {}",
                        e
                    ))
                })?
                .insert(txn_id.clone(), std::time::Instant::now());

            // 2. 逐条执行 DML（通过 StorageBackend 自动路由到目标分片）
            let mut responses = Vec::with_capacity(batch.operations.len());
            for op in &batch.operations {
                // 拒绝事务管理类 op
                if matches!(
                    op.operation,
                    DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
                ) {
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(PksError::InvalidOperation(format!(
                        "batch transactions must not contain Begin/Commit/Rollback operations (the transaction is managed implicitly by the batch); offending op: {}",
                        op.operation
                    )));
                }
                let mut tagged = op.clone();
                tagged.via.insert("transaction_id".into(), txn_id.clone());
                let resp = match self.execute(&tagged) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!(txn_id = %txn_id, error = %e, "2PC DML execution failed, triggering rollback");
                        let _ = self.storage.rollback_two_phase(&txn_id);
                        self.discard_batch_txn_buffers(&txn_id);
                        self.remove_batch_txn_start(&txn_id);
                        return Err(e);
                    }
                };
                if resp.error.is_some() {
                    tracing::warn!(txn_id = %txn_id, "2PC operation returned an error status, triggering rollback");
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Ok(vec![resp]);
                }
                responses.push(resp);
            }

            // 3. Commit 阶段（向所有参与者发送提交决定）
            // plan41.1 批次D：写路径对显式事务是工作集缓冲——COMMIT 决定前必须
            // 刷盘，否则缓冲行静默丢失（与单分片路径同一补偿）。
            if let Some(ws) = self.take_workspace(&txn_id) {
                if let Err(fe) = self.flush_workspace_to_storage(&txn_id, ws) {
                    let _ = self.storage.rollback_two_phase(&txn_id);
                    self.release_all_write_locks(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(fe);
                }
            }
            self.storage.commit_two_phase(&txn_id)?;
            self.release_all_write_locks(&txn_id);
            self.remove_batch_txn_start(&txn_id);
            return Ok(responses);
        }

        // ─── 单分片普通事务路径（原有逻辑）───
        self.storage.begin(&txn_id)?;
        self.txn_start_times()
            .write()
            .map_err(|e| {
                PksError::TransactionError(format!("failed to acquire transaction timetable lock (batch begin): {}", e))
            })?
            .insert(txn_id.clone(), std::time::Instant::now());

        let mut responses = Vec::with_capacity(batch.operations.len());
        for op in &batch.operations {
            // 拒绝事务管理类 op：注入外层 txn_id 会与隐式事务语义冲突
            if matches!(
                op.operation,
                DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            ) {
                let _ = self.storage.rollback(&txn_id);
                self.discard_batch_txn_buffers(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Err(PksError::InvalidOperation(format!(
                    "batch transactions must not contain Begin/Commit/Rollback operations (the transaction is managed implicitly by the batch); offending op: {}",
                    op.operation
                )));
            }
            // 注入 txn_id，使该 op 的写操作归属到本批量事务（覆盖客户端可能伪造的 id）
            let mut tagged = op.clone();
            tagged.via.insert("transaction_id".into(), txn_id.clone());
            // 同时处理两种失败：execute 返回 Err（如 TableNotFound/校验失败）或 Ok(resp.error)。
            // 任一失败都必须回滚 + 清理，否则会泄漏事务快照与 txn_start_times 记录。
            let resp = match self.execute(&tagged) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(txn_id = %txn_id, error = %e, "batch transaction rolled back due to an execution error");
                    if let Err(re) = self.storage.rollback(&txn_id) {
                        tracing::error!(
                            txn_id = %txn_id, error = %re,
                            "F4: batch transaction rollback failed; KV data may be inconsistent (index rollback was already limited)"
                        );
                    }
                    self.discard_batch_txn_buffers(&txn_id);
                    self.remove_batch_txn_start(&txn_id);
                    return Err(e);
                }
            };
            if resp.error.is_some() {
                // 任一失败 → 回滚整个批量，恢复 KV 数据
                tracing::warn!(txn_id = %txn_id, "batch transaction rolled back because an operation returned an error status");
                if let Err(re) = self.storage.rollback(&txn_id) {
                    tracing::error!(
                        txn_id = %txn_id, error = %re,
                        "F4: batch transaction rollback failed; KV data may be inconsistent (index rollback was already limited)"
                    );
                }
                self.discard_batch_txn_buffers(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Ok(vec![resp]);
            }
            responses.push(resp);
        }

        // 全部成功 → 提交。commit 本身也可能失败（存储 flush 错误），此时必须回滚 +
        // 清理，否则会泄漏事务快照与 txn_start_times 记录，且数据停留在半提交状态。
        //
        // plan41.1 批次D（数据丢失修复）：写路径对显式事务一律工作集缓冲
        // （insert.rs persist_insert_batch H5 语义），批量事务注入的 txn_batch_*
        // 也不例外。COMMIT 前必须把工作集刷入存储（与 execute_commit 同一管线：
        // 逐条 txn_journal undo 快照 + 索引收尾），否则 storage.commit 只提交
        // 空存储事务——响应 success 而缓冲行静默丢失。此前该缺陷同时泄漏表写锁
        // （锁挂 txn_batch_* 名下永不释放，该表后续写全部卡 TABLE_LOCK_TIMEOUT）。
        if let Some(ws) = self.take_workspace(&txn_id) {
            if let Err(fe) = self.flush_workspace_to_storage(&txn_id, ws) {
                tracing::error!(txn_id = %txn_id, error = %fe, "F4: batch workspace flush failed, rolling back");
                if let Err(re) = self.storage.rollback(&txn_id) {
                    tracing::error!(
                        txn_id = %txn_id, error = %re,
                        "F4: rollback also failed after flush failure; KV data may be inconsistent"
                    );
                }
                self.release_all_write_locks(&txn_id);
                self.remove_batch_txn_start(&txn_id);
                return Err(fe);
            }
        }
        if let Err(e) = self.storage.commit(&txn_id) {
            tracing::error!(txn_id = %txn_id, error = %e, "F4: batch transaction commit failed, rolling back");
            if let Err(re) = self.storage.rollback(&txn_id) {
                tracing::error!(
                    txn_id = %txn_id, error = %re,
                    "F4: rollback also failed after commit failure; KV data may be inconsistent"
                );
            }
            self.release_all_write_locks(&txn_id);
            self.remove_batch_txn_start(&txn_id);
            return Err(e);
        }
        self.release_all_write_locks(&txn_id);
        self.remove_batch_txn_start(&txn_id);
        Ok(responses)
    }

    /// F4: 批量事务结束（提交/回滚/拒绝）后清理 txn_start_times 记录。
    /// 锁失败只记日志不传播，避免掩盖原始业务错误。
    fn remove_batch_txn_start(&self, txn_id: &str) {
        match self.txn_start_times().write() {
            Ok(mut times) => {
                times.remove(txn_id);
            }
            Err(e) => {
                tracing::error!(txn_id = %txn_id, error = %e, "F4: failed to clean up batch transaction start time");
            }
        }
    }

    /// F4 收尾清理（plan41.1 批次D 补偿）：丢弃工作集缓冲 + 释放表写锁。
    ///
    /// 写路径对带 transaction_id 的 op 一律工作集缓冲（insert.rs H5 语义），
    /// 批量事务注入的 txn_batch_* 也不例外。错误/拒绝路径必须丢弃缓冲并
    /// 释放表写锁——否则缓冲行泄漏 + 该表后续所有写卡 TABLE_LOCK_TIMEOUT
    /// （P2x 同款锁泄漏）。
    fn discard_batch_txn_buffers(&self, txn_id: &str) {
        let _ = self.take_workspace(txn_id);
        self.release_all_write_locks(txn_id);
    }

    /// Phase 2: 检测操作是否需要跨分片 2PC
    fn check_needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        self.storage.needs_two_phase(ops)
    }

    /// 获取向量存储实例映射的引用
    #[cfg(feature = "vector-search")]
    #[allow(dead_code)]
    pub fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
    }

    // ─── BATCH-42-🔴-1：学习态快照访问器（宪法红线 4，learning_persist 挂载用） ───

    /// 导出 QueryTracker 学习态 + AdaptiveRouter 学习态为 JSON 值
    pub fn adaptive_state_json(&self) -> serde_json::Value {
        let (patterns, max_patterns, total_queries) = self.query_tracker.lock().snapshot();
        let mut obj = serde_json::Map::new();
        obj.insert(
            "query_tracker".into(),
            serde_json::json!({
                "patterns": patterns,
                "max_patterns": max_patterns,
                "total_queries": total_queries,
            }),
        );
        #[cfg(feature = "learned-index")]
        {
            // std RwLock：锁中毒时跳过该段（学习态是加速器不是正确性数据，降级安全）
            if let Ok(router) = self.adaptive_router.read() {
                let (features, hot_fields, threshold) = router.snapshot();
                obj.insert(
                    "adaptive_router".into(),
                    serde_json::json!({
                        "features": features,
                        "hot_fields": hot_fields,
                        "auto_optimize_threshold": threshold,
                    }),
                );
            }
        }
        serde_json::Value::Object(obj)
    }

    /// 从 JSON 文本恢复 QueryTracker + AdaptiveRouter 学习态（字段级：缺失段保持当前态）
    pub fn restore_adaptive_state(&self, text: &str) {
        let v: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "B42: adaptive.json 解析失败，保持冷启动");
                return;
            }
        };
        if let Some(qt) = v.get("query_tracker") {
            let patterns =
                serde_json::from_value::<HashMap<String, _>>(qt["patterns"].clone()).ok();
            let max_patterns = qt["max_patterns"].as_u64().map(|x| x as usize);
            let total_queries = qt["total_queries"].as_u64();
            if let (Some(p), Some(m), Some(t)) = (patterns, max_patterns, total_queries) {
                self.query_tracker.lock().restore(p, m, t);
            } else {
                tracing::warn!("B42: query_tracker 段形态不符，保持当前态");
            }
        }
        #[cfg(feature = "learned-index")]
        if let Some(ar) = v.get("adaptive_router") {
            let features = serde_json::from_value::<HashMap<String, _>>(ar["features"].clone()).ok();
            let hot_fields = serde_json::from_value::<HashMap<String, u64>>(ar["hot_fields"].clone()).ok();
            let threshold = ar["auto_optimize_threshold"].as_u64();
            if let (Some(f), Some(h), Some(t)) = (features, hot_fields, threshold) {
                if let Ok(mut router) = self.adaptive_router.write() {
                    router.restore(f, h, t);
                }
            } else {
                tracing::warn!("B42: adaptive_router 段形态不符，保持当前态");
            }
        }
    }

    /// 获取文本索引实例映射的引用
    #[cfg(feature = "fulltext")]
    pub fn text_indexes(&self) -> &RwLock<HashMap<String, TextPostingIndex>> {
        &self.text_indexes
    }

    /// 获取文本去重索引实例映射的引用
    pub(crate) fn dedup_indexes(&self) -> &RwLock<HashMap<String, TextDedupIndex>> {
        &self.dedup_indexes
    }

    /// 获取图流索引实例映射的引用
    #[cfg(feature = "graph")]
    pub(crate) fn graph_indexes(&self) -> &RwLock<HashMap<String, GraphStreamIndex>> {
        &self.graph_indexes
    }

    /// 获取备选索引管理器的引用
    #[cfg(feature = "learned-index")]
    pub(crate) fn alt_indexes(&self) -> &RwLock<AltIndexManager> {
        &self.alt_indexes
    }

    /// 获取 CAMAL 调优器实例映射的引用
    pub(crate) fn camal_tuners(&self) -> &RwLock<HashMap<String, CamalTuner>> {
        &self.camal_tuners
    }

    /// 获取幂等缓存的引用
    pub(crate) fn idempotency_cache(&self) -> &Arc<crate::protocol::IdempotencyCache> {
        &self.idempotency_cache
    }

    /// 获取索引重建读写锁的引用（调用方 text_hybrid_ops 需 vector-search+fulltext）
    #[cfg(all(feature = "vector-search", feature = "fulltext"))]
    pub(crate) fn index_rebuild_lock(&self) -> &RwLock<()> {
        &self.index_rebuild_lock
    }

    /// 获取知识图谱管理器的引用
    #[cfg(feature = "graph")]
    pub(crate) fn kg_graphs(&self) -> &RwLock<KgManager> {
        &self.kg_graphs
    }

    /// 获取 GraphRAG 引擎实例映射的引用
    #[cfg(feature = "graph")]
    pub(crate) fn graph_rag_engines(
        &self,
    ) -> &RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>> {
        &self.graph_rag_engines
    }

    /// 获取列存管理器的引用
    pub(crate) fn columnar_tables(&self) -> &RwLock<ColumnarManager> {
        &self.columnar_tables
    }

    /// 获取自动嵌入管理器的引用
    #[cfg(feature = "ai-native")]
    pub fn embed_manager(&self) -> &RwLock<crate::storage::auto_embed::AutoEmbedManager> {
        &self.embed_manager
    }

    /// 获取嵌入配置的引用
    #[cfg(feature = "ai-native")]
    pub fn embed_config(&self) -> &RwLock<crate::storage::auto_embed::EmbedConfig> {
        &self.embed_config
    }

    /// 获取事务开始时间映射的引用
    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试（TTL 超时路径测试需注入旧时间戳）
    #[doc(hidden)]
    pub fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_start_times
    }

    /// 获取已终结事务登记的引用（plan41 §11.20 幂等契约）
    pub(crate) fn txn_finalized(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_finalized
    }

    /// 获取 TransQL 引擎的 RwLock 引用
    #[cfg(feature = "vector-search")]
    pub fn transql_engine(&self) -> &RwLock<crate::storage::vector::transql::TransqlEngine> {
        &self.learning_state.transql.engine
    }

    /// 获取 WorkloadTuner 的引用
    #[cfg(feature = "vector-search")]
    pub(crate) fn workload_tuner(
        &self,
    ) -> &crate::storage::vector::self_learning::workload::WorkloadTuner {
        &self.learning_state.workload.tuner
    }
}

#[cfg(test)]
mod state_infra_tests {
    use super::*;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    #[test]
    fn auto_id_monotonic_per_table() {
        let e = executor();
        let a1 = e.next_auto_id("t1");
        let a2 = e.next_auto_id("t1");
        let a3 = e.next_auto_id("t1");
        assert!(a2 > a1 && a3 > a2, "同表单调递增");
        // 表间隔离（各自独立计数，不比较绝对值——只保证同表单调）
        let _ = e.next_auto_id("t2");
        let _ = e.next_auto_id("t2");
    }

    #[test]
    fn auto_id_recover_pushes_past_max() {
        // 🟡-2：重启恢复——计数器推过 max+1 防覆盖
        let e = executor();
        let _ = e.next_auto_id("r"); // 已用 1
        e.recover_auto_id_for_table("r", 100);
        let next = e.next_auto_id("r");
        assert!(next > 100, "恢复后 next={next} 应 > 100");
    }

    #[test]
    fn auto_id_recover_lower_max_no_regression() {
        // fetch_max 语义：max_existing < 当前计数器时不回退
        let e = executor();
        for _ in 0..10 {
            e.next_auto_id("r2"); // 计数器到 10
        }
        e.recover_auto_id_for_table("r2", 3); // 低 max 不回退
        let next = e.next_auto_id("r2");
        assert!(next > 10, "fetch_max 不回退: next={next}");
    }

    #[test]
    fn cache_table_key_contains_instance() {
        let e = executor();
        let k = e.cache_table_key("orders");
        assert!(k.contains("orders"), "{k}");
        assert!(k.contains("::"), "instance::table 格式: {k}");
    }

    #[test]
    fn bump_generation_monotonic() {
        let e = executor();
        let g1 = e.bump_generation("g");
        let g2 = e.bump_generation("g");
        let g3 = e.bump_generation("g");
        assert!(g2 > g1 && g3 > g2, "代数单调递增（缓存 fencing）");
        // 表间独立
        let other = e.bump_generation("other_t");
        assert!(other >= 1, "新表从 1 起");
    }

    #[test]
    fn next_txn_id_monotonic() {
        let e = executor();
        let t1 = e.next_txn_id();
        let t2 = e.next_txn_id();
        assert!(t2 > t1, "事务 ID 单调（saga_id 撞键防护 EXEC-010）");
    }

    #[test]
    fn builder_chain_smoke() {
        // 构造器链全链 smoke：各 with_* 返回 Self 可链式
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage)
            .with_admin_enabled(true)
            .with_rls_config(crate::auth::RlsConfig::default())
            .with_saga_journal_dir(std::env::temp_dir())
            .with_persist_dir(None);
        assert!(e.admin_enabled);
    }
}

#[cfg(test)]
mod state_builder_more_tests {
    use crate::DsqpExecutor;
    use std::sync::Arc;

    fn base() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    #[test]
    fn builder_chains_all_dimensions() {
        // 全链 builder：每一环返回 Self 可链式（编译期 + 运行期不 panic）
        let e = base()
            .with_admin_enabled(true)
            .with_rls_config(crate::auth::RlsConfig::default());
        let _ = e;
    }

    #[test]
    fn admin_toggle_states() {
        let on = base().with_admin_enabled(true);
        let off = base().with_admin_enabled(false);
        let _ = (on, off);
    }
}

// plan41.1 P0 批次D：auto_id 恢复 / generation / 2PL 包装 / 缓冲合并 / F4 批量事务
#[cfg(test)]
#[path = "state_cov_tests.rs"]
mod state_cov_tests;

// plan41.1 P0 批次N：builder 家族 + select 深臂 + uid 回填
#[cfg(test)]
#[path = "state_select_cov_tests.rs"]
mod state_select_cov_tests;

// plan41.1 P0 批次N：F4 批量事务 flush 失败臂（failpoints 门）
#[cfg(all(test, feature = "failpoints"))]
#[path = "state_batch_fp_tests.rs"]
mod state_batch_fp_tests;
