/// PKS-DB 引擎 v0.5 - 自研 Bitcask 存储引擎
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;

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
}
