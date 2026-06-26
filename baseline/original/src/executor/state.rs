/// 执行器状态管理模块
///
/// 职责：
/// 1. DsqpExecutor 结构体定义（字段声明）
/// 2. 构造函数 new()
/// 3. 实例字段访问器方法
use crate::error::PksResult;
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
use std::collections::HashMap;`r`nuse std::sync::atomic::{AtomicU64, Ordering};`r`nuse std::sync::{Arc, RwLock};`r`n`r`nstatic EXECUTOR_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// DSQP 执行器 - 智能适配器
///
/// 设计目标：将全局静态变量迁移为实例字段，支持多实例和测试隔离
pub struct DsqpExecutor {
    /// 存储后端接口（支持多引擎：Bitcask / PAX）
    pub(crate) storage: Arc<dyn StorageBackend>,`r`n    /// 实例级缓存命名空间，隔离全局查询缓存中的同名表查询。`r`n    pub(crate) instance_id: u64,`r`n    /// 单次查询最大返回条数（防止内存溢出）
    pub(crate) max_limit: u64,
    /// 向量存储实例映射 (table_name → VectorStore)
    pub(crate) vector_stores: RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>>,
    /// 文本索引实例映射 (table_name → TextPostingIndex)
    pub(crate) text_indexes: RwLock<HashMap<String, TextPostingIndex>>,
    /// 文本去重索引实例映射 (table_name → TextDedupIndex)
    pub(crate) dedup_indexes: RwLock<HashMap<String, TextDedupIndex>>,
    /// 图流索引实例映射 (table_name → GraphStreamIndex)
    pub(crate) graph_indexes: RwLock<HashMap<String, GraphStreamIndex>>,
    /// 备选索引管理器
    pub(crate) alt_indexes: RwLock<AltIndexManager>,
    /// CAMAL 调优器实例映射 (table_name → CamalTuner)
    pub(crate) camal_tuners: RwLock<HashMap<String, CamalTuner>>,
    /// 幂等缓存 (idempotency_key → (response, timestamp))
    pub(crate) idempotency_cache: RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>>,
    /// 索引重建读写锁
    pub(crate) index_rebuild_lock: RwLock<()>,
    /// 知识图谱管理器
    pub(crate) kg_graphs: RwLock<KgManager>,
    /// GraphRAG 引擎实例映射 (table_name → GraphRagEngine)
    pub(crate) graph_rag_engines:
        RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
    /// 列存管理器
    pub(crate) columnar_tables: RwLock<ColumnarManager>,
    /// 自动嵌入管理器
    pub(crate) embed_manager: RwLock<crate::storage::auto_embed::AutoEmbedManager>,
    /// 嵌入配置
    pub(crate) embed_config: RwLock<crate::storage::auto_embed::EmbedConfig>,
    /// 事务开始时间映射 (txn_id → Instant)
    pub(crate) txn_start_times: RwLock<HashMap<String, std::time::Instant>>,
    /// 实例级学习状态（Plan 4 Phase 3：TransQL引擎 + WorkloadTuner）
    pub(crate) learning_state: super::learning::TableLearningState,
}

impl DsqpExecutor {
    /// 创建新的执行器实例
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {`r`n            storage,`r`n            instance_id: EXECUTOR_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),`r`n            max_limit: 1000,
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

    /// 批量事务执行（原子性保证）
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

    /// 生成实例级表缓存键，隔离全局缓存中的同名表。`r`n    pub(crate) fn cache_table_key(&self, table: &str) -> String {`r`n        format!("{}::{}", self.instance_id, table)`r`n    }`r`n`r`n    /// 获取向量存储实例映射的引用`r`n    #[allow(dead_code)]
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
    pub(crate) fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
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
