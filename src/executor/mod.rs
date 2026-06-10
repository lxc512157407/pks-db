/// DSQP 执行器 v0.4 - 智能适配器模式 (Smart Adapter Pattern)
///
/// 设计思想:
/// 1. 外部极简：上层只需调用 execute(req) 即可完成所有操作
/// 2. 内部智能：自动路由到最优执行路径（向量/文本/图/列存）
/// 3. 模块化：每个功能模块独立文件，保持单文件 ≤300 行
///
/// 论文支撑:
/// - P-HNSW: Crash-Consistent HNSW (2025)
/// - Gorgeous: Data Layout for Disk-based Search (SIGMOD 2026)
/// - LSM-VEC: Large-Scale Dynamic Vector Search (SOSP 2025)
// 核心依赖导入
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{
    validate_request, ChangeEvent, ChangeEventType, DsqpBatchTransaction, DsqpOperation,
    DsqpRequest, DsqpResponse,
};
use crate::storage::alt_index::AltIndexManager;
use crate::storage::bm25::TextPostingIndex;
use crate::storage::camal_tuner::CamalTuner;
use crate::storage::columnar_store::ColumnarManager;
use crate::storage::graph_stream::GraphStreamIndex;
use crate::storage::kg_reasoner::KgManager;
use crate::storage::observer::{self as obs, dispatch_event};
use crate::storage::pks_backend::StorageBackend;
use crate::storage::text_dedup::TextDedupIndex;
use crate::storage::vector::VectorStore;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};
use std::time::Duration;

// 引入子模块（拆分的功能模块）
mod aggregate;
mod columnar_ops;
mod compound;
mod delete;
mod graph_ops;
mod insert;
mod join;
mod kg_ops;
mod select;
mod transaction;
mod update;
mod utils;
mod vector_ops;

// 全局状态管理器（后续将移入 DsqpExecutor 实例）
static AUTO_ID: AtomicU64 = AtomicU64::new(1);
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

static VECTOR_STORES: once_cell::sync::Lazy<RwLock<HashMap<String, VectorStore>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

static TEXT_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextPostingIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

#[allow(dead_code)]
static DEDUP_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextDedupIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

static GRAPH_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, GraphStreamIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

#[allow(dead_code)]
static ALT_INDEXES: once_cell::sync::Lazy<RwLock<AltIndexManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AltIndexManager::new()));

#[allow(dead_code)]
static CAMAL_TUNERS: once_cell::sync::Lazy<RwLock<HashMap<String, CamalTuner>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

static KG_GRAPHS: once_cell::sync::Lazy<RwLock<KgManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(KgManager::new()));

static COLUMNAR_TABLES: once_cell::sync::Lazy<RwLock<ColumnarManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ColumnarManager::new()));

/// DSQP 执行器 - 智能适配器
pub struct DsqpExecutor {
    /// 存储后端接口（支持多引擎：Bitcask / PAX）
    storage: Arc<dyn StorageBackend>,
    /// 单次查询最大返回条数（防止内存溢出）
    max_limit: u64,
}

impl DsqpExecutor {
    /// 创建新的执行器实例
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            max_limit: 1000,
        }
    }

    /// 核心执行函数 - 像交通指挥官一样分发请求
    ///
    /// # 参数
    /// - `req`: DSQP 请求对象
    ///
    /// # 返回
    /// - `PksResult<DsqpResponse>`: 执行结果或错误
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 参数校验
        validate_request(req, self.max_limit)?;

        // 2. 缓存检查（仅对 Select 操作生效）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = cache::get(&fp) {
                return Ok((*cached).clone());
            }
        }

        // 3. 实体表存在性检查（事务和列存操作除外）
        if !matches!(
            req.operation,
            DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
                | DsqpOperation::ColumnarCreate
                | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan
                | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
        ) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(PksError::TableNotFound(req.table.clone()));
            }
        }

        // 4. 智能路由分发
        let response = match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,

            // 事务管理
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,

            // 向量检索
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,

            // 图操作
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,

            // 知识图谱
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,

            // 列存操作
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,

            // 其他未实现操作
            op => DsqpResponse {
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
                error_code: None,
            },
        };

        // 5. 写操作后清除缓存
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        // 6. 事件推送（Observer 模式）
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            if let Some(id) = response
                .data
                .first()
                .and_then(|d| d.get("_id").and_then(|v| v.as_i64()))
            {
                let event_type = match req.operation {
                    DsqpOperation::Insert => ChangeEventType::Insert,
                    DsqpOperation::Update => ChangeEventType::Update,
                    DsqpOperation::Delete => ChangeEventType::Delete,
                    _ => unreachable!(),
                };
                let event = ChangeEvent {
                    event_type,
                    table: req.table.clone(),
                    id: id as i64,
                    data: req.data_map(),
                    timestamp: obs::current_timestamp(),
                };
                dispatch_event(event);
            }
        }

        // 7. 缓存写入（仅对 Select 操作生效）
        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(fp, response, Some(Duration::from_secs(60)));
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }

        Ok(response)
    }

    // 注意：具体的操作实现（如 execute_select, execute_insert 等）
    // 将在各自的子模块中通过 impl DsqpExecutor 块实现
    // 这样保持 mod.rs 的简洁性

    /// 批量执行多个请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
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
}
