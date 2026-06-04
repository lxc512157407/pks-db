/// PKS-DB 引擎 - 数据库顶层接口
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::storage::emdb_backend::{EmdbBackend, StorageBackend};
use std::path::Path;
use std::sync::Arc;

/// PKS-DB 数据库引擎
pub struct PksDb {
    executor: DsqpExecutor,
    storage: Arc<EmdbBackend>,
}

impl PksDb {
    /// 打开/创建数据库
    pub fn open(path: &Path) -> PksResult<Self> {
        let storage = Arc::new(EmdbBackend::new());
        storage.open(path)?;
        let executor = DsqpExecutor::new(storage.clone());
        Ok(Self { executor, storage })
    }

    /// 创建内存数据库
    pub fn open_memory() -> PksResult<Self> {
        let storage = Arc::new(EmdbBackend::open_memory());
        let executor = DsqpExecutor::new(storage.clone());
        Ok(Self { executor, storage })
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
        crate::cache::clear()
    }

    /// 列出所有已注册实体
    pub fn list_tables(&self) -> Vec<String> {
        crate::entity::list_entities()
    }
}
