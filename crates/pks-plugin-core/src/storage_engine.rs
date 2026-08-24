//! 存储引擎插件 trait — 存储后端的抽象接口
//!
//! Plan34 S4-批A 自根包 `src/plugin/storage.rs` 下沉：S3-a 将 StorageBackend
//! 契约化进 pks-common 后，本 trait 零实现域依赖，随契约层安家。
//! 具体引擎插件（BitcaskEnginePlugin/PaxEnginePlugin）仍在根包 plugin/storage.rs
//! ——它们依赖 pks-bitcask/pks-storage 实现域，契约层不引实现。

use crate::registry::Plugin;
use pks_common::storage_backend::StorageBackend;
use pks_common::PksResult;
use std::sync::Arc;

/// 存储引擎插件接口
pub trait StorageEnginePlugin: Plugin {
    /// 创建存储后端实例（内存模式）
    fn create_memory_backend(&self) -> PksResult<Arc<dyn StorageBackend>>;

    /// 创建存储后端实例（持久化模式）
    fn create_persistent_backend(
        &self,
        path: &std::path::Path,
    ) -> PksResult<Arc<dyn StorageBackend>>;

    /// 引擎类型标识（如 "bitcask"、"pax"）
    fn engine_type(&self) -> &str;
}
