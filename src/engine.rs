/// PKS-DB 引擎 v0.5 - 自研 Bitcask 存储引擎
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pax_backend::PaxBackend;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;
use tokio::task::JoinSet;

/// PKS-DB 数据库引擎
pub struct PksDb {
    storage: Arc<dyn StorageBackend>,
}

impl PksDb {
    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory()?);
        Ok(Self { storage })
    }

    /// 创建持久化数据库
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_path(path)?);
        Ok(Self { storage })
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
        Ok(Self { storage })
    }

    /// 创建表（注册实体）
    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        self.storage.create_table(&entity)
    }

    /// 执行 DSQP 请求
    pub fn execute(&self, request: &DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute(request)
    }

    /// 批量执行 DSQP 请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<crate::protocol::DsqpResponse> {
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute_batch(requests)
    }

    /// 获取缓存统计
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        crate::cache::stats()
    }

    /// 清空缓存
    pub fn clear_cache(&self) {
        crate::cache::clear();
    }

    /// 列出所有已注册实体
    pub fn list_tables(&self) -> Vec<String> {
        crate::entity::list_entities()
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 手动刷盘
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()
    }

    /// 异步执行 DSQP 请求（通过 spawn_blocking 避免阻塞 tokio 运行时）
    ///
    /// 存储层是同步的（mmap + 原子操作），通过 spawn_blocking 卸载到阻塞线程池，
    /// 确保高并发场景下不会阻塞 async runtime。
    pub async fn execute_async(&self, request: DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
            executor.execute(&request)
        })
        .await
        .unwrap_or_else(|e| Err(crate::error::PksError::DatabaseError(format!("异步执行失败: {}", e))))
    }

    /// 异步批量执行（每个请求独立 spawn_blocking，真正并行）
    ///
    /// 适用于批量查询场景：多个独立查询可以同时在不同线程执行。
    pub async fn execute_batch_async(&self, requests: Vec<DsqpRequest>) -> Vec<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let mut join_set = JoinSet::new();
        let total = requests.len();

        for req in requests {
            let storage = Arc::clone(&storage);
            join_set.spawn_blocking(move || {
                let executor = DsqpExecutor::new(storage);
                executor.execute(&req).unwrap_or_else(|e| Self::error_response(&req, e))
            });
        }

        Self::collect_batch_results(&mut join_set, total).await
    }

    /// 构建错误响应
    fn error_response(req: &DsqpRequest, e: crate::error::PksError) -> crate::protocol::DsqpResponse {
        crate::protocol::DsqpResponse {
            data: vec![],
            total: None,
            operation: req.operation.to_string(),
            table: req.table.clone(),
            error: Some(e.to_string()),
            error_code: None,
        }
    }

    /// 收集批量执行结果（记录 JoinError 而非静默丢弃）
    async fn collect_batch_results(
        join_set: &mut JoinSet<crate::protocol::DsqpResponse>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut results = Vec::with_capacity(expected);
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => results.push(r),
                Err(e) => {
                    // JoinError 表示任务 panic 或被取消，记录日志并生成错误响应
                    tracing::error!("批量执行任务失败: {}", e);
                    results.push(crate::protocol::DsqpResponse {
                        data: vec![],
                        total: None,
                        operation: "unknown".into(),
                        table: String::new(),
                        error: Some(format!("任务执行异常: {}", e)),
                        error_code: None,
                    });
                }
            }
        }
        results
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
        .unwrap_or_else(|e| Err(crate::error::PksError::DatabaseError(format!("异步事务执行失败: {}", e))))
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
