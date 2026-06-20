/// PKS-DB 引擎 v0.5 - 自研 Bitcask 存储引擎
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::plugin::PluginRegistry;
use crate::protocol::DsqpRequest;
use crate::storage::pipeline_core::builder::PipelineBuilder;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;
use tokio::task::JoinSet;

mod builder;
mod config;
mod vector_persist;

pub use builder::PksDbBuilder;

/// PKS-DB 数据库引擎
pub struct PksDb {
    storage: Arc<dyn StorageBackend>,
    /// 持久化的 DSQP 执行器实例（承载所有实例级状态）
    pub(crate) executor: Arc<DsqpExecutor>,
    /// 实体注册表（实例级隔离，Plan 4 P4.R1）
    ///
    /// 共享给所有衍生 DsqpExecutor（async/backup/restore），替代全局 ENTITY_GRAPH。
    /// `create_table` 时同步写入此处与 storage 层（后者仍写全局 registry 以向后兼容）。
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 向量索引持久化目录（open_path 时设置）
    persist_dir: Option<std::path::PathBuf>,
    /// 插件注册中心（Plan 6 插件化架构）
    registry: Arc<PluginRegistry>,
}

impl PksDb {
    pub(crate) fn from_components(
        storage: Arc<dyn StorageBackend>,
        registry: Arc<PluginRegistry>,
        persist_dir: Option<std::path::PathBuf>,
    ) -> PksResult<Self> {
        Self::validate_pipeline_components()?;
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let executor = Arc::new(
            DsqpExecutor::new(Arc::clone(&storage)).with_entity_graph(Arc::clone(&entity_graph)),
        );
        Ok(Self {
            storage,
            executor,
            entity_graph,
            persist_dir,
            registry,
        })
    }

    fn validate_pipeline_components() -> PksResult<()> {
        let core = Box::new(crate::storage::pax_backend::core::PaxCore::new());
        let pipeline = PipelineBuilder::new().with_in_memory_wal().build(core);
        crate::storage::core::StorageCore::put_raw(&pipeline, b"__startup_probe__", b"ok")?;
        let _ = crate::storage::core::StorageCore::get_raw(&pipeline, b"__startup_probe__")?;
        Ok(())
    }

    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        PksDbBuilder::memory().build()
    }

    /// 创建持久化数据库（自动加载向量索引）
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path).build()?;
        vector_persist::load_vector_stores(&db.persist_dir, &db.executor);
        Ok(db)
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        PksDbBuilder::memory().with_engine("pax").build()
    }

    /// 创建表（注册实体）
    ///
    /// P4.R1：在 storage 层注册（向后兼容全局 registry）之外，同步写入实例级
    /// `entity_graph`，使本实例的 `verify_entity_table` 不再依赖全局状态。
    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        self.storage.create_table(&entity)?;
        self.entity_graph.insert(entity.table_name.clone(), entity);
        Ok(())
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
        crate::cache::stats()
    }

    /// 清空缓存
    pub fn clear_cache(&self) {
        crate::cache::clear();
    }

    /// 列出本实例已注册的所有实体表名（实例隔离，Plan 6 P6.R19）
    ///
    /// 必须读 `self.entity_graph` 而非全局 `crate::entity::list_entities()`，
    /// 否则实例 A 创建的表会被实例 B 的 list_tables 看见（隔离失效）。
    pub fn list_tables(&self) -> Vec<String> {
        self.entity_graph.iter().map(|r| r.key().clone()).collect()
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 获取插件注册中心引用（Plan 6）
    pub fn registry(&self) -> Arc<PluginRegistry> {
        Arc::clone(&self.registry)
    }

    /// 手动刷盘（KV 刷盘 + 向量索引持久化）
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()?;
        vector_persist::save_vector_stores(&self.persist_dir, &self.executor)?;
        Ok(())
    }

    /// 备份数据库（KV 刷盘 + 向量索引快照导出）
    pub fn backup(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage))
            .with_entity_graph(Arc::clone(&self.entity_graph));
        executor.execute(&request)
    }

    /// 从备份恢复数据库（向量索引重建）
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage))
            .with_entity_graph(Arc::clone(&self.entity_graph));
        executor.execute(&request)
    }

    /// 异步执行 DSQP 请求（通过 spawn_blocking 避免阻塞 tokio 运行时）
    ///
    /// 存储层是同步的（mmap + 原子操作），通过 spawn_blocking 卸载到阻塞线程池，
    /// 确保高并发场景下不会阻塞 async runtime。
    pub async fn execute_async(
        &self,
        request: DsqpRequest,
    ) -> PksResult<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage).with_entity_graph(entity_graph);
            executor.execute(&request)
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
    ///
    /// 适用于批量查询场景：多个独立查询可以同时在不同线程执行。
    /// 结果顺序与输入请求顺序一致（通过索引映射保证）。
    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        let mut join_set = JoinSet::new();
        let total = requests.len();

        // 使用索引标记每个任务，保证结果顺序与输入一致
        for (idx, req) in requests.into_iter().enumerate() {
            let storage = Arc::clone(&storage);
            let eg = Arc::clone(&entity_graph);
            join_set.spawn_blocking(move || {
                let executor = DsqpExecutor::new(storage).with_entity_graph(eg);
                let resp = executor
                    .execute(&req)
                    .unwrap_or_else(|e| Self::error_response(&req, e));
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
    /// JoinSet 按完成顺序返回结果，通过索引映射重排为提交顺序。
    async fn collect_batch_results(
        join_set: &mut JoinSet<(usize, crate::protocol::DsqpResponse)>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut indexed: Vec<(usize, crate::protocol::DsqpResponse)> = Vec::with_capacity(expected);

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => indexed.push(r),
                Err(e) => {
                    // JoinError 表示任务 panic 或被取消，记录日志并生成错误响应
                    tracing::error!("批量执行任务失败: {}", e);
                    indexed.push((
                        expected,
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: "unknown".into(),
                            table: String::new(),
                            error: Some(format!("任务执行异常: {}", e)),
                            error_code: None,
                            ..Default::default()
                        },
                    ));
                }
            }
        }

        // 按原始索引排序，恢复提交顺序
        indexed.sort_by_key(|(idx, _)| *idx);
        indexed.into_iter().map(|(_, resp)| resp).collect()
    }

    /// 异步批量事务（原子性保证，全成功则提交，任一失败则回滚）
    pub async fn execute_batch_transaction_async(
        &self,
        batch: crate::protocol::DsqpBatchTransaction,
    ) -> PksResult<Vec<crate::protocol::DsqpResponse>> {
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage).with_entity_graph(entity_graph);
            executor.execute_batch_transaction(&batch)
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
        let _ = self.flush();
    }
}
