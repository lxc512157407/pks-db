/// 执行器状态管理模块
///
/// 职责：
/// 1. DsqpExecutor 结构体定义（字段声明）
/// 2. 构造函数 new()
/// 3. 实例字段访问器方法
use crate::entity::{EntityDef, RelationGraph};
use crate::error::PksResult;
use crate::protocol::{DsqpBatchTransaction, DsqpRequest, DsqpResponse};
use crate::storage::ChangeBus;
use crate::storage::alt_index::AltIndexManager;
use crate::storage::approx_query_cache::ApproxQueryCache;
use crate::storage::bm25::TextPostingIndex;
use crate::storage::zset_view::ZSetView;
use crate::storage::camal_tuner::CamalTuner;
use crate::storage::columnar_store::ColumnarManager;
use crate::storage::graph_stream::GraphStreamIndex;
use crate::storage::kg_reasoner::KgManager;
use crate::storage::learned_index::AdaptiveRouter;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::text_dedup::TextDedupIndex;
use crate::storage::vector::VectorStore;
use dashmap::DashMap;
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
    pub(crate) entity_graph: Arc<DashMap<String, EntityDef>>,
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
    /// 向量存储实例映射 (table_name -> VectorStore)
    pub(crate) vector_stores: RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>>,
    /// 文本索引实例映射 (table_name -> TextPostingIndex)
    pub(crate) text_indexes: RwLock<HashMap<String, TextPostingIndex>>,
    /// 文本去重索引实例映射 (table_name -> TextDedupIndex)
    pub(crate) dedup_indexes: RwLock<HashMap<String, TextDedupIndex>>,
    /// 图流索引实例映射 (table_name -> GraphStreamIndex)
    pub(crate) graph_indexes: RwLock<HashMap<String, GraphStreamIndex>>,
    /// 备选索引管理器
    pub(crate) alt_indexes: RwLock<AltIndexManager>,
    /// CAMAL 调优器实例映射 (table_name -> CamalTuner)
    pub(crate) camal_tuners: RwLock<HashMap<String, CamalTuner>>,
    /// 幂等缓存 (idempotency_key -> (response, timestamp))
    pub(crate) idempotency_cache: RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>>,
    /// 索引重建读写锁
    pub(crate) index_rebuild_lock: RwLock<()>,
    /// 知识图谱管理器
    pub(crate) kg_graphs: RwLock<KgManager>,
    /// GraphRAG 引擎实例映射 (table_name -> GraphRagEngine)
    pub(crate) graph_rag_engines:
        RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
    /// 列存管理器
    pub(crate) columnar_tables: RwLock<ColumnarManager>,
    /// 自动嵌入管理器
    pub(crate) embed_manager: RwLock<crate::storage::auto_embed::AutoEmbedManager>,
    /// 嵌入配置
    pub(crate) embed_config: RwLock<crate::storage::auto_embed::EmbedConfig>,
    /// 事务开始时间映射 (txn_id -> Instant)
    pub(crate) txn_start_times: RwLock<HashMap<String, std::time::Instant>>,
    /// DiskANN indices mapped by table name — S-3: instance-ized from global static
    pub(crate) diskann_indices: RwLock<HashMap<String, crate::storage::diskann::DiskAnnIndex>>,
    /// 实例级学习状态（Plan 4 Phase 3：TransQL 引擎 + WorkloadTuner）
    pub(crate) learning_state: super::learning::TableLearningState,
    /// 基础监控计数器（Plan 10 M1/M2：实例级查询数 + 延迟累计）
    ///
    /// 通过 execute() 入口/出口埋点记录，避免侵入各操作处理器。
    /// 多实例隔离：每个 DsqpExecutor 持有独立计数器，不共享全局状态。
    pub(crate) metrics: crate::metrics::PksMetrics,
    /// B81: 实例级查询计划缓存（替代全局 PLAN_CACHE_VALUE）
    pub(crate) plan_cache: Arc<crate::cache::PlanCache<Value>>,
    /// B81: 实例级全局二级索引（替代全局 GSI）
    pub(crate) gsi: parking_lot::Mutex<crate::storage::secondary_index::GlobalSecondaryIndex>,
    /// B126: 实例级观察者系统（替代全局 observer statics）
    pub(crate) observers: Arc<crate::storage::observer::ObserverSystem>,
    /// M13: 实例级 LAI 自适应路由器，替代全局 ADAPTIVE_ROUTER。
    pub(crate) adaptive_router: RwLock<AdaptiveRouter>,
    /// M13: 实例级变更广播总线，替代全局 CHANGE_BUS。
    pub(crate) change_bus: Arc<ChangeBus>,
    /// 实例级近似查询缓存（替代全局静态 approx_cache）
    pub(crate) approx_cache: ApproxQueryCache,
    /// W5: 实例级 DBSP Z-set 增量物化视图（替代全局 VIEWS static）
    pub(crate) zset_view: RwLock<ZSetView>,
    /// Saga 事务日志目录（实例级隔离）
    ///
    /// None 时回退到 current_dir（兼容旧行为）。
    /// PksDb::from_components 会注入 persist_dir，
    /// 避免多实例/多测试共享同一个 saga_journal.jsonl 导致日志损坏。
    #[doc(hidden)]
    pub saga_journal_dir: Option<std::path::PathBuf>,
    /// A50: 实例级沙箱注册表（替代全局 SANDBOX static）
    #[doc(hidden)]
    pub sandbox: std::sync::Mutex<crate::storage::sandbox::SandboxRegistry>,
    /// A57/A58: 实例级国密加密守卫（替代全局 CRYPTO_GUARD static）
    /// from_env() 返回 Option<CryptoGuard>，None 表示未启用加密
    pub(crate) crypto_guard: std::sync::Mutex<Option<crate::storage::crypto_guard::CryptoGuard>>,
    /// A58: 最近一次 SM3 完整性哈希（实例级隔离）
    pub(crate) last_integrity_hash: std::sync::RwLock<[u8; 32]>,
}

impl DsqpExecutor {
    /// 创建新的执行器实例
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            entity_graph: Arc::new(DashMap::new()),
            relation_graph: Arc::new(RelationGraph::new()),
            instance_id: EXECUTOR_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            max_limit: 1000,
            vector_stores: RwLock::new(HashMap::new()),
            text_indexes: RwLock::new(HashMap::new()),
            dedup_indexes: RwLock::new(HashMap::new()),
            graph_indexes: RwLock::new(HashMap::new()),
            alt_indexes: RwLock::new(AltIndexManager::new()),
            camal_tuners: RwLock::new(HashMap::new()),
            idempotency_cache: RwLock::new(HashMap::new()),
            index_rebuild_lock: RwLock::new(()),
            kg_graphs: RwLock::new(KgManager::new()),
            graph_rag_engines: RwLock::new(HashMap::new()),
            columnar_tables: RwLock::new(ColumnarManager::new()),
            embed_manager: RwLock::new(crate::storage::auto_embed::AutoEmbedManager::new_dummy(
                256,
            )),
            embed_config: RwLock::new(crate::storage::auto_embed::EmbedConfig::default()),
            txn_start_times: RwLock::new(HashMap::new()),
            diskann_indices: RwLock::new(HashMap::new()),
            learning_state: super::learning::TableLearningState::new(),
            metrics: crate::metrics::PksMetrics::new(),
            plan_cache: Arc::new(crate::cache::PlanCache::new(512)),
            gsi: parking_lot::Mutex::new(
                crate::storage::secondary_index::GlobalSecondaryIndex::new(),
            ),
            observers: Arc::new(crate::storage::observer::ObserverSystem::new()),
            adaptive_router: RwLock::new(AdaptiveRouter::new()),
            change_bus: ChangeBus::new(),
            approx_cache: ApproxQueryCache::new(),
            zset_view: RwLock::new(ZSetView::new()),
            saga_journal_dir: None,
            sandbox: std::sync::Mutex::new(crate::storage::sandbox::SandboxRegistry::new()),
            crypto_guard: std::sync::Mutex::new(
                crate::storage::crypto_guard::CryptoGuard::from_env()
                    .expect("B2: CryptoGuard 配置非法，禁止静默降级为未启用状态"),
            ),
            last_integrity_hash: std::sync::RwLock::new([0u8; 32]),
        }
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

    /// 注入 Saga 日志目录（构造器模式，实例级隔离）
    pub fn with_saga_journal_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.saga_journal_dir = Some(dir);
        self
    }

    /// 注入 Saga 日志目录（Option 版本，None 时保持默认）
    pub fn with_saga_journal_dir_opt(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.saga_journal_dir = dir;
        self
    }

    /// 生成实例级表缓存键，隔离全局查询缓存中的同名表（Plan 4 多实例安全）
    ///
    /// 格式：`{instance_id}::{table}`，确保不同 DsqpExecutor 实例的同名表缓存互不污染。
    pub(crate) fn cache_table_key(&self, table: &str) -> String {
        format!("{}::{}", self.instance_id, table)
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

    /// 批量事务执行（EXEC-004 注意：当前实现无回滚，非真正原子性）
    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        let mut responses = Vec::new();
        for op in &batch.operations {
            let resp = self.execute(op)?;
            if resp.error.is_some() {
                return Ok(vec![resp]);
            }
            responses.push(resp);
        }
        Ok(responses)
    }

    /// 获取向量存储实例映射的引用
    #[allow(dead_code)]
    pub(crate) fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
    }

    /// 获取文本索引实例映射的引用
    pub(crate) fn text_indexes(&self) -> &RwLock<HashMap<String, TextPostingIndex>> {
        &self.text_indexes
    }

    /// 获取文本去重索引实例映射的引用
    pub(crate) fn dedup_indexes(&self) -> &RwLock<HashMap<String, TextDedupIndex>> {
        &self.dedup_indexes
    }

    /// 获取图流索引实例映射的引用
    pub(crate) fn graph_indexes(&self) -> &RwLock<HashMap<String, GraphStreamIndex>> {
        &self.graph_indexes
    }

    /// 获取备选索引管理器的引用
    pub(crate) fn alt_indexes(&self) -> &RwLock<AltIndexManager> {
        &self.alt_indexes
    }

    /// 获取 CAMAL 调优器实例映射的引用
    pub(crate) fn camal_tuners(&self) -> &RwLock<HashMap<String, CamalTuner>> {
        &self.camal_tuners
    }

    /// 获取幂等缓存的引用
    pub(crate) fn idempotency_cache(
        &self,
    ) -> &RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>> {
        &self.idempotency_cache
    }

    /// 获取索引重建读写锁的引用
    pub(crate) fn index_rebuild_lock(&self) -> &RwLock<()> {
        &self.index_rebuild_lock
    }

    /// 获取知识图谱管理器的引用
    pub(crate) fn kg_graphs(&self) -> &RwLock<KgManager> {
        &self.kg_graphs
    }

    /// 获取 GraphRAG 引擎实例映射的引用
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
    pub(crate) fn embed_manager(&self) -> &RwLock<crate::storage::auto_embed::AutoEmbedManager> {
        &self.embed_manager
    }

    /// 获取嵌入配置的引用
    pub(crate) fn embed_config(&self) -> &RwLock<crate::storage::auto_embed::EmbedConfig> {
        &self.embed_config
    }

    /// 获取事务开始时间映射的引用
    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试（TTL 超时路径测试需注入旧时间戳）
    #[doc(hidden)]
    pub fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_start_times
    }

    /// 获取 TransQL 引擎的 RwLock 引用
    pub(crate) fn transql_engine(&self) -> &RwLock<crate::storage::vector::transql::TransqlEngine> {
        &self.learning_state.transql.engine
    }

    /// 获取 WorkloadTuner 的引用
    pub(crate) fn workload_tuner(
        &self,
    ) -> &crate::storage::vector::self_learning::workload::WorkloadTuner {
        &self.learning_state.workload.tuner
    }
}
