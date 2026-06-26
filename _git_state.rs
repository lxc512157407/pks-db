/// 鎵ц鍣ㄧ姸鎬佺鐞嗘ā鍧?///
/// 鑱岃矗锛?/// 1. DsqpExecutor 缁撴瀯浣撳畾涔夛紙瀛楁澹版槑锛?/// 2. 鏋勯€犲嚱鏁?new()
/// 3. 瀹炰緥瀛楁璁块棶鍣ㄦ柟娉?use crate::error::PksResult;
use crate::protocol::{DsqpBatchTransaction, DsqpRequest, DsqpResponse};
use crate::storage::alt_index::AltIndexManager;
use crate::storage::bm25::TextPostingIndex;
use crate::storage::camal_tuner::CamalTuner;
use crate::storage::columnar_store::ColumnarManager;
use crate::storage::graph_stream::GraphStreamIndex;
use crate::storage::kg_reasoner::KgManager;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::text_dedup::TextDedupIndex;
use crate::storage::vector::VectorStore;
use parking_lot::Mutex as PLMutex;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// DSQP 鎵ц鍣?- 鏅鸿兘閫傞厤鍣?///
/// 璁捐鐩爣锛氬皢鍏ㄥ眬闈欐€佸彉閲忚縼绉讳负瀹炰緥瀛楁锛屾敮鎸佸瀹炰緥鍜屾祴璇曢殧绂?pub struct DsqpExecutor {
    /// 瀛樺偍鍚庣鎺ュ彛锛堟敮鎸佸寮曟搸锛欱itcask / PAX锛?    pub(crate) storage: Arc<dyn StorageBackend>,
    /// 鍗曟鏌ヨ鏈€澶ц繑鍥炴潯鏁帮紙闃叉鍐呭瓨婧㈠嚭锛?    pub(crate) max_limit: u64,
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
    /// 绱㈠紩閲嶅缓璇诲啓閿?    pub(crate) index_rebuild_lock: RwLock<()>,
    /// 鐭ヨ瘑鍥捐氨绠＄悊鍣?    pub(crate) kg_graphs: RwLock<KgManager>,
    /// GraphRAG 寮曟搸瀹炰緥鏄犲皠 (table_name 鈫?GraphRagEngine)
    pub(crate) graph_rag_engines:
        RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
    /// 鍒楀瓨绠＄悊鍣?    pub(crate) columnar_tables: RwLock<ColumnarManager>,
    /// 鑷姩宓屽叆绠＄悊鍣?    pub(crate) embed_manager: RwLock<crate::storage::auto_embed::AutoEmbedManager>,
    /// 宓屽叆閰嶇疆
    pub(crate) embed_config: RwLock<crate::storage::auto_embed::EmbedConfig>,
    /// 浜嬪姟寮€濮嬫椂闂存槧灏?(txn_id 鈫?Instant)
    pub(crate) txn_start_times: RwLock<HashMap<String, std::time::Instant>>,
    /// 瀹炰緥绾у涔犵姸鎬侊紙Plan 4 Phase 3锛歍ransQL寮曟搸 + WorkloadTuner锛?    pub(crate) learning_state: super::learning::TableLearningState,
}

impl DsqpExecutor {
    /// 鍒涘缓鏂扮殑鎵ц鍣ㄥ疄渚?    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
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
            learning_state: super::learning::TableLearningState::new(),
        }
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

    /// 鑾峰彇鍚戦噺瀛樺偍瀹炰緥鏄犲皠鐨勫紩鐢?    #[allow(dead_code)]
    pub(crate) fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
    }

    /// 鑾峰彇鏂囨湰绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?    pub(crate) fn text_indexes(&self) -> &RwLock<HashMap<String, TextPostingIndex>> {
        &self.text_indexes
    }

    /// 鑾峰彇鏂囨湰鍘婚噸绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?    pub(crate) fn dedup_indexes(&self) -> &RwLock<HashMap<String, TextDedupIndex>> {
        &self.dedup_indexes
    }

    /// 鑾峰彇鍥炬祦绱㈠紩瀹炰緥鏄犲皠鐨勫紩鐢?    pub(crate) fn graph_indexes(&self) -> &RwLock<HashMap<String, GraphStreamIndex>> {
        &self.graph_indexes
    }

    /// 鑾峰彇澶囬€夌储寮曠鐞嗗櫒鐨勫紩鐢?    pub(crate) fn alt_indexes(&self) -> &RwLock<AltIndexManager> {
        &self.alt_indexes
    }

    /// 鑾峰彇 CAMAL 璋冧紭鍣ㄥ疄渚嬫槧灏勭殑寮曠敤
    pub(crate) fn camal_tuners(&self) -> &RwLock<HashMap<String, CamalTuner>> {
        &self.camal_tuners
    }

    /// 鑾峰彇骞傜瓑缂撳瓨鐨勫紩鐢?    pub(crate) fn idempotency_cache(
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

    /// 鑾峰彇 GraphRAG 寮曟搸瀹炰緥鏄犲皠鐨勫紩鐢?    pub(crate) fn graph_rag_engines(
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

    /// 鑾峰彇宓屽叆閰嶇疆鐨勫紩鐢?    pub(crate) fn embed_config(&self) -> &RwLock<crate::storage::auto_embed::EmbedConfig> {
        &self.embed_config
    }

    /// 鑾峰彇浜嬪姟寮€濮嬫椂闂存槧灏勭殑寮曠敤
    pub(crate) fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_start_times
    }

    /// 鑾峰彇 TransQL 寮曟搸鐨?RwLock 寮曠敤
    pub(crate) fn transql_engine(&self) -> &RwLock<crate::storage::vector::transql::TransqlEngine> {
        &self.learning_state.transql.engine
    }

    /// 鑾峰彇 WorkloadTuner 鐨勫紩鐢?    pub(crate) fn workload_tuner(
        &self,
    ) -> &crate::storage::vector::self_learning::workload::WorkloadTuner {
        &self.learning_state.workload.tuner
    }
}
