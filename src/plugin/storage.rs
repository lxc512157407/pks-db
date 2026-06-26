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

    /// PAX 是纯内存列式 OLAP 引擎，设计上每次扫描后即弃数据，无持久化必要。
    ///
    /// 明确拒绝而非静默返回内存后端（铁律 9：真正修复，禁止掩饰）。
    /// 上层若调用 `create_persistent_backend_by("pax", path)` 会立即收到 Err，
    /// 不会出现"假装成功 → 重启丢数据"的隐患。
    fn create_persistent_backend(
        &self,
        _path: &std::path::Path,
    ) -> crate::error::PksResult<Arc<dyn StorageBackend>> {
        Err(crate::error::PksError::PluginError(
            "PAX 引擎是纯内存列式引擎，不支持持久化模式（Plan 6 P6.R16 设计决策）".into(),
        ))
    }

    fn engine_type(&self) -> &str {
        "pax"
    }
}
