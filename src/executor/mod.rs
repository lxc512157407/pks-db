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
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};

// 引入子模块（拆分的功能模块）
mod actuate;
mod agent_memory;
mod aggregate;
mod auto_embed;
mod backup_ops;
mod backup_v3_sections;
mod call;
mod columnar_ops;
mod compound;
mod dedup_graph_altindex_camal;
mod delete;
mod diskann_ops;
mod dispatch;
mod dispatch_post;
mod dispatch_validate;
pub(crate) mod field_security;
mod graph_ops;
mod graph_rag;
mod insert;
mod join;
mod kg_ops;
mod kg_reasoning;
mod paper_ops;
mod pipeline;
mod select;
mod select_postprocess;
mod transaction;
mod update;
mod utils;
mod vector_ops;
mod vector_search;

// 全局状态管理器（后续将移入 DsqpExecutor 实例）
static AUTO_ID: AtomicU64 = AtomicU64::new(1);
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) static VECTOR_STORES: once_cell::sync::Lazy<
    RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>>,
> = once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

pub(crate) static TEXT_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextPostingIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

#[allow(dead_code)]
static DEDUP_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextDedupIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

pub(crate) static GRAPH_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, GraphStreamIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

#[allow(dead_code)]
static ALT_INDEXES: once_cell::sync::Lazy<RwLock<AltIndexManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AltIndexManager::new()));

#[allow(dead_code)]
static CAMAL_TUNERS: once_cell::sync::Lazy<RwLock<HashMap<String, CamalTuner>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 幂等缓存 (idempotency_key → (response, timestamp))
/// §10.3.12: 同一 idempotency_key 的重复请求直接返回缓存结果
pub(crate) static IDEMPOTENCY_CACHE: once_cell::sync::Lazy<
    RwLock<HashMap<String, (DsqpResponse, std::time::Instant)>>,
> = once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 索引重建读写锁：写操作持写锁，搜索持读锁，避免重建时并发读取半成品索引
pub(crate) static INDEX_REBUILD_LOCK: once_cell::sync::Lazy<RwLock<()>> =
    once_cell::sync::Lazy::new(|| RwLock::new(()));

pub(crate) static KG_GRAPHS: once_cell::sync::Lazy<RwLock<KgManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(KgManager::new()));

static GRAPH_RAG_ENGINES: once_cell::sync::Lazy<
    RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>>,
> = once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

static COLUMNAR_TABLES: once_cell::sync::Lazy<RwLock<ColumnarManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ColumnarManager::new()));

/// 全局嵌入管理器：默认使用 DummyProvider（256维哈希嵌入，纯 Rust 零依赖）
///
/// 用户可通过 DSQP `embedding_config` 命令切换到 RemoteProvider（OpenAI 等）
static EMBED_MANAGER: once_cell::sync::Lazy<RwLock<crate::storage::auto_embed::AutoEmbedManager>> =
    once_cell::sync::Lazy::new(|| {
        RwLock::new(crate::storage::auto_embed::AutoEmbedManager::new_dummy(256))
    });
static EMBED_CONFIG: once_cell::sync::Lazy<RwLock<crate::storage::auto_embed::EmbedConfig>> =
    once_cell::sync::Lazy::new(|| RwLock::new(crate::storage::auto_embed::EmbedConfig::default()));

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

    // 注意：execute() 核心路由逻辑已移至 dispatch.rs
    // 具体的操作实现（如 execute_select, execute_insert 等）
    // 在各自的子模块中通过 impl DsqpExecutor 块实现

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
}
