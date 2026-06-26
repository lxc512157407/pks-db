/// PKS-DB 引擎 v0.5 - 自研 Bitcask 存储引擎
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pax_backend::PaxBackend;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;
use tokio::task::JoinSet;

mod config;
mod vector_persist;

/// PKS-DB 数据库引擎
pub struct PksDb {
    storage: Arc<dyn StorageBackend>,
    /// 持久化的 DSQP 执行器实例（承载所有实例级状态）
    executor: Arc<DsqpExecutor>,
    /// 向量索引持久化目录（open_path 时设置）
    persist_dir: Option<std::path::PathBuf>,
}

impl PksDb {
    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory()?);
        let executor = Arc::new(DsqpExecutor::new(Arc::clone(&storage)));
        Ok(Self {
            storage,
            executor,
            persist_dir: None,
        })
    }

    /// 创建持久化数据库（自动加载向量索引）
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_path(path)?);
        let executor = Arc::new(DsqpExecutor::new(Arc::clone(&storage)));
        let db = Self {
            storage,
            executor,
            persist_dir: Some(path.to_path_buf()),
        };
        // 自动加载已持久化的向量索引
        vector_persist::load_vector_stores(&db.persist_dir, &db.executor);
        Ok(db)
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
        let executor = Arc::new(DsqpExecutor::new(Arc::clone(&storage)));
        Ok(Self {
            storage,
            executor,
            persist_dir: None,
        })
    }

    /// 创建表（注册实体）
    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        self.storage.create_table(&entity)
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

    /// 列出当前数据库实例中的表
    pub fn list_tables(&self) -> Vec<String> {
        self.storage.list_tables().unwrap_or_default()
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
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
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute(&request)
    }

    /// 从备份恢复数据库（向量索引重建）
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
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
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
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

    /// 异步批量执行。
    ///
    /// 纯读请求并发执行；写请求保持提交顺序，避免同表索引写入竞争导致可见性丢失。
    /// 结果顺序与输入请求顺序一致。
    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        if requests.iter().any(Self::is_write_request) {
            return self.execute_batch_ordered_async(requests).await;
        }

        let storage = Arc::clone(&self.storage);
        let mut join_set = JoinSet::new();
        let total = requests.len();

        for (idx, req) in requests.into_iter().enumerate() {
            let storage = Arc::clone(&storage);
            join_set.spawn_blocking(move || {
                let executor = DsqpExecutor::new(storage);
                let resp = executor
                    .execute(&req)
                    .unwrap_or_else(|e| Self::error_response(&req, e));
                (idx, resp)
            });
        }

        Self::collect_batch_results(&mut join_set, total).await
    }

    async fn execute_batch_ordered_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
            requests
                .into_iter()
                .map(|req| {
                    executor
                        .execute(&req)
                        .unwrap_or_else(|e| Self::error_response(&req, e))
                })
                .collect()
        })
        .await
        .unwrap_or_else(|e| {
            vec![crate::protocol::DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "batch".into(),
                table: String::new(),
                error: Some(format!("批量写入任务异常: {}", e)),
                error_code: None,
                ..Default::default()
            }]
        })
    }

    fn is_write_request(req: &DsqpRequest) -> bool {
        matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Upsert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
        )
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
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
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
