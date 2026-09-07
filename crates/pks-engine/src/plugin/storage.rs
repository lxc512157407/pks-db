//! 存储引擎插件（Plan34 S4-批A：trait 已下沉 pks-plugin-core/storage_engine.rs）
//!
//! StorageEnginePlugin trait 随 StorageBackend 契约化（pks-common）彻底
//! 零实现域依赖，已入契约 crate。具体插件（BitcaskEnginePlugin/
//! PaxEnginePlugin）依赖 pks-bitcask/pks-storage 实现域后端，随根包
//! PluginRegistryExt 装配逻辑留在本文件——S4-批C pks-executor crate 化时
//! 随装配域整体裁定去向。

use crate::plugin::registry::Plugin;
use crate::plugin::types::PluginCategory;
use crate::storage::pks_backend::StorageBackend;
pub use pks_plugin_core::StorageEnginePlugin;
use std::sync::Arc;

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
    /// PluginRegistry 的后端工厂经 as_storage_engine_any() + 根包 downcast
    /// 找到此插件（不写则默认 None，引擎不可被发现）。
    fn as_storage_engine_any(&self) -> Option<&dyn std::any::Any> {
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

    /// 标记此插件同时也是存储引擎（as_storage_engine_any + 根包 downcast）。
    fn as_storage_engine_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

impl StorageEnginePlugin for PaxEnginePlugin {
    fn create_memory_backend(&self) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Ok(Arc::new(crate::storage::pax_backend::PaxBackend::try_new()?))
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
