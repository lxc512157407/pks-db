//! 存储引擎插件 trait — 存储后端的抽象接口
//!
//! 所有存储引擎（Bitcask、PAX 等）均需实现此 trait，
//! 由 PluginRegistry 统一管理，PksDb 按配置选择引擎。

use crate::plugin::registry::Plugin;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;

/// 存储引擎插件接口
pub trait StorageEnginePlugin: Plugin {
    /// 创建存储后端实例（内存模式）
    fn create_memory_backend(&self) -> crate::error::PksResult<Arc<dyn StorageBackend>>;

    /// 创建存储后端实例（持久化模式）
    fn create_persistent_backend(
        &self,
        path: &std::path::Path,
    ) -> crate::error::PksResult<Arc<dyn StorageBackend>>;

    /// 引擎类型标识（如 "bitcask"、"pax"）
    fn engine_type(&self) -> &str;
}
