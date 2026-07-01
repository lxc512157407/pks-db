/// 鎵ц鍣ㄧ姸鎬佺鐞嗘ā鍧?
///
/// 鑱岃矗锛?
/// 1. DsqpExecutor 缁撴瀯浣撳畾涔夛紙瀛楁澹版槑锛?
/// 2. 鏋勯€犲嚱鏁?new()
/// 3. 瀹炰緥瀛楁璁块棶鍣ㄦ柟娉?
use crate::entity::{EntityDef, RelationGraph};
use crate::error::PksResult;
use crate::protocol::{DsqpBatchTransaction, DsqpRequest, DsqpResponse};
use crate::storage::ChangeBus;
use crate::storage::alt_index::AltIndexManager;
use crate::storage::bm25::TextPostingIndex;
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

/// 鎵ц鍣ㄥ疄渚?ID 鐢熸垚鍣紙Plan 4锛氭瘡涓?DsqpExecutor 瀹炰緥鑾峰緱鍞竴 ID锛岄殧绂诲叏灞€缂撳瓨鍛藉悕绌洪棿锛?
// STATIC_OK: 原子实例ID计数器，线程安全递增
static EXECUTOR_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// DSQP 鎵ц鍣?- 鏅鸿兘閫傞厤鍣?
///
/// 璁捐鐩爣锛氬皢鍏ㄥ眬闈欐€佸彉閲忚縼绉讳负瀹炰緥瀛楁锛屾敮鎸佸瀹炰緥鍜屾祴璇曢殧绂?
pub struct DsqpExecutor {
    /// 瀛樺偍鍚庣鎺ュ彛锛堟敮鎸佸寮曟搸锛欱itcask / PAX锛?
    pub(crate) storage: Arc<dyn StorageBackend>,
    /// 瀹炰綋娉ㄥ唽琛紙瀹炰緥绾ч殧绂伙紝Plan 4 P4.R1锛氭浛浠ｅ叏灞€ ENTITY_GRAPH锛?
    ///
    /// 鐢?PksDb 鎸佹湁鍏变韩 `Arc<DashMap>`锛屾墍鏈夎鐢熸墽琛屽櫒锛坅sync/backup/restore锛?
    /// 閫氳繃 `with_entity_graph` 娉ㄥ叆鍚屼竴浠藉紩鐢紝纭繚瀹炰緥鍐呬竴鑷淬€佽法瀹炰緥闅旂銆?
    pub(crate) entity_graph: Arc<DashMap<String, EntityDef>>,
    /// 关系图实例（实例级隔离，Plan 4 P4.R1：替代全局 RELATION_GRAPH）
    ///
    /// 与 entity_graph 同源，由 PksDb 持有共享 Arc，所有衍生 executor 通过
    /// with_relation_graph 注入同一份引用，确保 JOIN 路径查询实例内一致。
    #[doc(hidden)]
    pub relation_graph: Arc<RelationGraph>,
    /// 瀹炰緥绾х紦瀛樺懡鍚嶇┖闂?ID锛岄殧绂诲叏灞€鏌ヨ缂撳瓨涓殑鍚屽悕琛ㄦ煡锛圥lan 4 澶氬疄渚嬪畨鍏級
    #[doc(hidden)]
    pub instance_id: u64,
    /// 鍗曟鏌ヨ鏈€澶ц繑鍥炴潯鏁帮紙闃叉鍐呭瓨婧㈠嚭锛?
    #[doc(hidden)]
    pub max_limit: u64,
    /// 鍚戦噺瀛樺偍瀹炰緥鏄犲皠 (table_name 鈫?VectorStore)
    pub(crate) vector_stores: RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>>,
    /// 鏂囨湰绱㈠紩瀹炰緥鏄犲皠 (table_name 鈫?TextPostingIndex)
    pub(crate) text_indexes: RwLock<HashMap<String, TextPostingIndex>>,
    /// 鏂囨湰鍘婚噸绱㈠紩瀹炰緥鏄犲皠 (table_name 鈫?TextDedupIndex)
    pub(crate) dedup_indexes: RwLock<HashMap<String, TextDedupIndex>>,
    /// 鍥炬祦绱㈠紩瀹炰緥鏄犲皠 (table_name 鈫?GraphStreamIndex)
    pub(crate) graph_indexes: RwLock<HashMap<String, GraphStreamIndex>>,
    /// 澶囬€夌储寮曠鐞嗗櫒
    pub(crate) alt_indexes: RwLock<AltIndexManager>,
    /// CAMAL 璋冧紭鍣ㄥ疄渚嬫槧灏?(table_name 鈫?CamalTuner)
    pub(crate) camal_tuners: RwLock<HashMap<String, CamalTuner>>,
    /// 骞傜瓑缂撳瓨 (idempotency_key 鈫?(response, timestamp))
    pub(crate) idempotency_cache: RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>>,
    /// 绱㈠紩閲嶅缓璇诲啓閿?
    pub(crate) index_rebuild_lock: RwLock<()>,
    /// 鐭ヨ瘑鍥捐氨绠＄悊鍣?
    pub(crate) kg_graphs: RwLock<KgManager>,
    /// GraphRAG 寮曟搸瀹炰緥鏄犲皠 (table_name 鈫?GraphRagEngine)
    pub(crate) graph_rag_engines:
        RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
    /// 鍒楀瓨绠＄悊鍣?
    pub(crate) columnar_tables: RwLock<ColumnarManager>,
    /// 鑷姩宓屽叆绠＄悊鍣?
    pub(crate) embed_manager: RwLock<crate::storage::auto_embed::AutoEmbedManager>,
    /// 宓屽叆閰嶇疆
    pub(crate) embed_config: RwLock<crate::storage::auto_embed::EmbedConfig>,
    /// 浜嬪姟寮€濮嬫椂闂存槧灏?(txn_id 鈫?Instant)
    pub(crate) txn_start_times: RwLock<HashMap<String, std::time::Instant>>,
    /// DiskANN indices mapped by table name — S-3: instance-ized from global static
    pub(crate) diskann_indices: RwLock<HashMap<String, crate::storage::diskann::DiskAnnIndex>>,
    /// 瀹炰緥绾х浆涔犵姸鎬侊紙Plan 4 Phase 3锛欶ransQL寮曟搸 + WorkloadTuner锛?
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
    /// Saga 事务日志目录（实例级隔离）
    ///
    /// None 时回退到 current_dir（兼容旧行为）。
    /// PksDb::from_components 会注入 persist_dir，
    /// 避免多实例/多测试共享同一个 saga_journal.jsonl 导致日志损坏。
    #[doc(hidden)]
    pub saga_journal_dir: Option<std::path::PathBuf>,
    /// Instance-level approximate query cache (S-3: replaces global static APPROX_CACHE)
    pub(crate) approx_cache: crate::storage::approx_query_cache::ApproxQueryCache,
}

impl DsqpExecutor {
    /// 鍒涘缓鏂扮殑鎵ц鍣ㄥ疄渚?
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
            saga_journal_dir: None,
            approx_cache: crate::storage::approx_query_cache::ApproxQueryCache::new(),
        }
    }

    /// 娉ㄥ叆鍏变韩瀹炰綋娉ㄥ唽琛紙鏋勯€犲櫒妯″紡锛孭lan 4 P4.R1 瀹炰緥闅旂锛?
    ///
    /// PksDb 鎸佹湁鍞竴鐨?`entity_graph`锛屾墍鏈夐€氳繃 `new()` 琛嶇敓鐨勬墽琛屽櫒
    /// 锛坆ackup / restore / async 璺緞锛夊繀椤昏皟鐢ㄦ鏂规硶缁戝畾鍚屼竴浠藉紩鐢紝
    /// 鍚﹀垯璇ユ墽琛屽櫒灏嗕娇鐢ㄨ嚜甯︾殑绌烘敞鍐岃〃锛屽鑷?`verify_entity_table` 鍏ㄩ儴澶辫触銆?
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

    /// 鐢熸垚瀹炰緥绾ц〃缂撳瓨閿紝闅旂鍏ㄥ眬鏌ヨ缂撳瓨涓殑鍚屽悕琛紙Plan 4 澶氬疄渚嬪畨鍏級
    ///
    /// 鏍煎紡锛歚{instance_id}::{table}`锛岀‘淇濅笉鍚?DsqpExecutor 瀹炰緥鐨勫悓鍚嶈〃缂撳瓨浜掍笉姹℃煋銆?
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

    /// 鎵归噺鎵ц澶氫釜璇锋眰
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

    /// 鎵归噺浜嬪姟鎵ц锛堝師瀛愭€т繚璇侊級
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

    /// 鑾峰彇鍚戦噺瀛樺偍瀹炰緥鏄犲皠鐨勫紩鐢?
    #[allow(dead_code)]
    pub(crate) fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
    }

    /// 鑾峰彇鏂囨湰绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?
    pub(crate) fn text_indexes(&self) -> &RwLock<HashMap<String, TextPostingIndex>> {
        &self.text_indexes
    }

    /// 鑾峰彇鏂囨湰鍘婚噸绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?
    pub(crate) fn dedup_indexes(&self) -> &RwLock<HashMap<String, TextDedupIndex>> {
        &self.dedup_indexes
    }

    /// 鑾峰彇鍥炬祦绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?
    pub(crate) fn graph_indexes(&self) -> &RwLock<HashMap<String, GraphStreamIndex>> {
        &self.graph_indexes
    }

    /// 鑾峰彇澶囬€夌储寮曠鐞嗗櫒鐨勫紩鐢?
    pub(crate) fn alt_indexes(&self) -> &RwLock<AltIndexManager> {
        &self.alt_indexes
    }

    /// 鑾峰彇 CAMAL 璋冧紭鍣ㄥ疄渚嬫槧灏勭殑寮曠敤
    pub(crate) fn camal_tuners(&self) -> &RwLock<HashMap<String, CamalTuner>> {
        &self.camal_tuners
    }

    /// 鑾峰彇骞傜瓑缂撳瓨鐨勫紩鐢?
    pub(crate) fn idempotency_cache(
        &self,
    ) -> &RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>> {
        &self.idempotency_cache
    }

    /// 鑾峰彇绱㈠紩閲嶅缓璇诲啓閿佺殑寮曠敤
    pub(crate) fn index_rebuild_lock(&self) -> &RwLock<()> {
        &self.index_rebuild_lock
    }

    /// 鑾峰彇鐭ヨ瘑鍥捐氨绠＄悊鍣ㄧ殑寮曠敤
    pub(crate) fn kg_graphs(&self) -> &RwLock<KgManager> {
        &self.kg_graphs
    }

    /// 鑾峰彇 GraphRAG 寮曟搸瀹炰緥鏄犲皠鐨勫紩鐢?
    pub(crate) fn graph_rag_engines(
        &self,
    ) -> &RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>> {
        &self.graph_rag_engines
    }

    /// 鑾峰彇鍒楀瓨绠＄悊鍣ㄧ殑寮曠敤
    pub(crate) fn columnar_tables(&self) -> &RwLock<ColumnarManager> {
        &self.columnar_tables
    }

    /// 鑾峰彇鑷姩宓屽叆绠＄悊鍣ㄧ殑寮曠敤
    pub(crate) fn embed_manager(&self) -> &RwLock<crate::storage::auto_embed::AutoEmbedManager> {
        &self.embed_manager
    }

    /// 鑾峰彇宓屽叆閰嶇疆鐨勫紩鐢?
    pub(crate) fn embed_config(&self) -> &RwLock<crate::storage::auto_embed::EmbedConfig> {
        &self.embed_config
    }

    /// 鑾峰彇浜嬪姟寮€濮嬫椂闂存槧灏勭殑寮曠敤
    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试（TTL 超时路径测试需注入旧时间戳）
    #[doc(hidden)]
    pub fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_start_times
    }

    /// 鑾峰彇 TransQL 寮曟搸鐨?RwLock 寮曠敤
    pub(crate) fn transql_engine(&self) -> &RwLock<crate::storage::vector::transql::TransqlEngine> {
        &self.learning_state.transql.engine
    }

    /// 鑾峰彇 WorkloadTuner 鐨勫紩鐢?
    pub(crate) fn workload_tuner(
        &self,
    ) -> &crate::storage::vector::self_learning::workload::WorkloadTuner {
        &self.learning_state.workload.tuner
    }
}
