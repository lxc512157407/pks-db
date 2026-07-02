//! 存储引擎插件 trait — 存储后端的抽象接口
//!
//! 所有存储引擎（Bitcask、PAX 等）均需实现此 trait，
//! 由 PluginRegistry 统一管理，PksDb 按配置选择引擎。

use crate::plugin::registry::{Plugin, PluginCategory};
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

/// Bitcask 存储引擎插件。
pub struct BitcaskEnginePlugin;

impl Plugin for BitcaskEnginePlugin {
    fn name(&self) -> &str {
        "storage:pks.bitcask"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 6, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Storage
    }

    /// 标记此插件同时也是存储引擎。
    /// 使 PluginRegistry::create_memory_backend_by 能通过
    /// as_storage_engine() 向下转型找到此插件（不写则默认 None，引擎不可被发现）。
    fn as_storage_engine(&self) -> Option<&dyn crate::plugin::StorageEnginePlugin> {
        Some(self)
    }
}

impl StorageEnginePlugin for BitcaskEnginePlugin {
    fn create_memory_backend(&self) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Ok(Arc::new(
            crate::storage::bitcask_backend::BitcaskBackend::open_memory()?,
        ))
    }

    fn create_persistent_backend(
        &self,
        path: &std::path::Path,
    ) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Ok(Arc::new(
            crate::storage::bitcask_backend::BitcaskBackend::open_path(path)?,
        ))
    }

    fn engine_type(&self) -> &str {
        "bitcask"
    }
}

/// PAX 列式存储引擎插件。
pub struct PaxEnginePlugin;

impl Plugin for PaxEnginePlugin {
    fn name(&self) -> &str {
        "storage:pks.pax"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 6, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Storage
    }

    /// 标记此插件同时也是存储引擎。
    fn as_storage_engine(&self) -> Option<&dyn crate::plugin::StorageEnginePlugin> {
        Some(self)
    }
}

impl StorageEnginePlugin for PaxEnginePlugin {
    fn create_memory_backend(&self) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Ok(Arc::new(crate::storage::pax_backend::PaxBackend::new()))
    }

    /// PAX 持久化后端（P6.R16 方案 B：真实实现）。
    ///
    /// 调用 `PaxBackend::open_path(path)` 加载已有 `.pax` 文件 + schema，
    /// 后续写入通过 WAL 记录，`save()` 落盘。
    ///
    /// 若 path 不存在或为空目录，返回空引擎（首次启动场景）。
    fn create_persistent_backend(
        &self,
        path: &std::path::Path,
    ) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Ok(Arc::new(
            crate::storage::pax_backend::PaxBackend::open_path(path)?,
        ))
    }

    fn engine_type(&self) -> &str {
        "pax"
    }
}
