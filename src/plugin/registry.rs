#![allow(clippy::items_after_test_module)]
//! 插件注册中心
//!
//! 统一管理所有插件的注册、查询、版本冲突检测。
//! 使用 RwLock 保证线程安全（符合铁律 4：状态移入实例字段）。
//!
//! 设计参考：Anarchy in the Database (PVLDB 2025)

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::types::is_valid_plugin_name;

pub use super::types::{PluginCategory, RegistryError};

/// 插件基础 trait
///
/// 所有插件必须实现此 trait。
/// 子 trait（ProtocolPlugin、StorageEnginePlugin 等）需继承 Plugin。
/// trait object 安全：全部方法接收 &self，无泛型参数。
pub trait Plugin: Send + Sync {
    /// 插件唯一名称，格式 "<category>:<vendor>.<name>"（如 "protocol:pks.dsqp"、"storage:pks.bitcask"）
    fn name(&self) -> &str;

    /// 语义化版本 (major, minor, patch)
    fn version(&self) -> (u32, u32, u32);

    /// 插件分类
    fn category(&self) -> PluginCategory;

    /// 如果此插件也是存储引擎，返回 StorageEnginePlugin 引用。
    /// 默认返回 None（非存储引擎插件）。
    /// 子 trait 实现者应重写此方法返回 Some(self)。
    fn as_storage_engine(&self) -> Option<&dyn crate::plugin::StorageEnginePlugin> {
        None
    }

    /// 如果此插件也是 Embedding 插件，返回 EmbeddingPlugin 引用。
    /// 默认返回 None（非 Embedding 插件）。
    /// 子 trait 实现者应重写此方法返回 Some(self)。
    fn as_embedding_plugin(&self) -> Option<&dyn crate::plugin::EmbeddingPlugin> {
        None
    }

    /// 如果此插件也是索引插件，返回 IndexPlugin 引用。
    /// 默认返回 None（非索引插件）。
    /// 子 trait 实现者应重写此方法返回 Some(self)。
    fn as_index_plugin(&self) -> Option<&dyn crate::plugin::IndexPlugin> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Plugin, PluginCategory, PluginRegistry};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;

    struct RegistryTestPlugin;

    impl Plugin for RegistryTestPlugin {
        fn name(&self) -> &str {
            "index:pks.registry_test"
        }

        fn version(&self) -> (u32, u32, u32) {
            (1, 0, 0)
        }

        fn category(&self) -> PluginCategory {
            PluginCategory::Index
        }
    }

    fn poisoned_registry_with_plugin() -> PluginRegistry {
        let registry = PluginRegistry::new();
        registry
            .register(Arc::new(RegistryTestPlugin))
            .expect("test plugin registration should succeed");
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = registry
                .plugins
                .write()
                .expect("write lock should be available");
            panic!("poison plugin registry lock");
        }));
        registry
    }

    #[test]
    fn l2_list_recovers_from_poisoned_read_lock() {
        let registry = poisoned_registry_with_plugin();
        assert_eq!(registry.count(), 1);
        assert!(registry.contains("index:pks.registry_test"));
        assert_eq!(registry.list(), vec!["index:pks.registry_test".to_string()]);
    }

    #[test]
    fn l2_category_queries_recover_from_poisoned_read_lock() {
        let registry = poisoned_registry_with_plugin();
        assert_eq!(registry.version("index:pks.registry_test"), Some((1, 0, 0)));
        assert_eq!(
            registry.category_of("index:pks.registry_test"),
            Some(PluginCategory::Index)
        );
        assert_eq!(
            registry.get_by_category(PluginCategory::Index),
            vec!["index:pks.registry_test".to_string()]
        );
    }
}

/// 插件注册中心
///
/// 线程安全（内部 RwLock），支持并发读写。
/// 每个 PksDb 实例拥有独立的 PluginRegistry。
pub struct PluginRegistry {
    // 使用 Arc<dyn Plugin> 而非 Box<dyn Plugin>：Arc 允许 PluginRegistry 在需要时
    // 向外部返回插件的共享引用（如 get 方法），避免 RwLockReadGuard 生命周期陷阱。
    plugins: RwLock<HashMap<String, Arc<dyn Plugin>>>,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginRegistry {
    /// 创建空的注册中心
    pub fn new() -> Self {
        Self {
            plugins: RwLock::new(HashMap::new()),
        }
    }

    /// 使用默认核心插件预填充。
    pub fn with_defaults() -> Self {
        let registry = Self::new();
        // B123: 核心插件注册失败应 panic 而非静默继续，
        // 这些是编译时已知的内部插件，名称冲突意味着代码 bug
        registry
            .register(Arc::new(crate::plugin::DsqpProtocolPlugin))
            .expect("B123: 核心插件 DsqpProtocolPlugin 注册失败（不应发生）");
        registry
            .register(Arc::new(crate::plugin::BitcaskEnginePlugin))
            .expect("B123: 核心插件 BitcaskEnginePlugin 注册失败（不应发生）");
        registry
            .register(Arc::new(crate::plugin::PaxEnginePlugin))
            .expect("B123: 核心插件 PaxEnginePlugin 注册失败（不应发生）");
        registry
            .register(Arc::new(crate::plugin::SmCryptoPlugin))
            .expect("B123: 核心插件 SmCryptoPlugin 注册失败（不应发生）");
        #[cfg(feature = "spatial")]
        registry
            .register(Arc::new(crate::plugin::RTreeIndexPlugin::new_default()))
            .expect("B123: 核心插件 RTreeIndexPlugin 注册失败（不应发生）");
        registry
    }

    /// 根据配置启用/禁用核心插件构建注册中心。
    pub fn from_config(config: &crate::config::PluginConfig) -> Self {
        let registry = Self::new();
        registry.register_core_plugins(config);
        registry
    }

    /// 按配置在当前注册中心上注册核心插件。
    ///
    /// 每个核心插件独立注册：若某插件因名称冲突（同名异版本）等原因注册失败，
    /// 记录 error 后继续，不中断其余插件注册（容错）。拆为独立 `&self` 方法，
    /// 便于针对已存在冲突的注册中心测试容错路径（from_config 恒起新空表，
    /// 冲突分支无法经其触发）。
    pub fn register_core_plugins(&self, config: &crate::config::PluginConfig) {
        if config.dsqp_enabled {
            self.register_core_plugin(
                Arc::new(crate::plugin::DsqpProtocolPlugin),
                "DsqpProtocolPlugin",
            );
        }
        if config.bitcask_enabled {
            self.register_core_plugin(
                Arc::new(crate::plugin::BitcaskEnginePlugin),
                "BitcaskEnginePlugin",
            );
        }
        if config.pax_enabled {
            self.register_core_plugin(Arc::new(crate::plugin::PaxEnginePlugin), "PaxEnginePlugin");
        }
        if config.crypto_enabled {
            self.register_core_plugin(Arc::new(crate::plugin::SmCryptoPlugin), "SmCryptoPlugin");
        }
    }

    /// 注册单个核心插件：失败时记录 error 但不中断后续插件注册（容错）。
    fn register_core_plugin(&self, plugin: Arc<dyn Plugin>, name: &str) {
        if let Err(e) = self.register(plugin) {
            tracing::error!("核心插件 {} 注册失败: {:?}", name, e);
        }
    }

    /// 注册插件
    ///
    /// - 同名同版本 → 幂等成功
    /// - 同名异版本 → 返回 NameConflict 错误
    /// - 空名称 → 返回 InvalidName
    /// - 名称不符合铁律 25 格式 → 返回 InvalidName
    pub fn register(&self, plugin: Arc<dyn Plugin>) -> Result<(), RegistryError> {
        let name = plugin.name().to_string();
        if name.is_empty() {
            return Err(RegistryError::InvalidName(name));
        }
        // L39 修复：铁律 25 运行期校验 — 格式必须为 <category>:<vendor>.<name>
        // 正则：^(protocol|storage|security|observability|optimizer|index):[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$
        // 为避免引入 regex 依赖，手工校验三段式格式；非法名称直接拒绝，避免裸名跨类别冲突。
        if !is_valid_plugin_name(&name) {
            tracing::warn!(
                "插件名 '{}' 不符合铁律 25 格式 (category:vendor.name)，将在 CI 阻断",
                name
            );
            return Err(RegistryError::InvalidName(name));
        }

        let mut plugins = self
            .plugins
            .write()
            .map_err(|_| RegistryError::LockPoisoned("rwlock poisoned during register".into()))?;

        if let Some(existing) = plugins.get(&name) {
            let ev = existing.version();
            let nv = plugin.version();
            if ev == nv {
                return Ok(()); // 幂等
            }
            return Err(RegistryError::NameConflict(name, ev, nv));
        }

        plugins.insert(name, plugin);
        Ok(())
    }

    /// 按分类查询所有匹配的插件名称列表
    ///
    /// 预留 API（Plan 10+ 管理面将使用），当前零外部调用，禁止删除。
    #[allow(dead_code)]
    pub fn get_by_category(&self, category: PluginCategory) -> Vec<String> {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in get_by_category; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        plugins
            .iter()
            .filter(|(_, p)| p.category() == category)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// 列出所有已注册插件名称
    pub fn list(&self) -> Vec<String> {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in list; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        plugins.keys().cloned().collect()
    }

    /// 查询插件是否已注册
    pub fn contains(&self, name: &str) -> bool {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in contains; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        plugins.contains_key(name)
    }

    /// 已注册插件总数
    pub fn count(&self) -> usize {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in count; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        plugins.len()
    }

    /// 注销指定插件
    pub fn unregister(&self, name: &str) -> Result<(), RegistryError> {
        let mut plugins = self
            .plugins
            .write()
            .map_err(|_| RegistryError::LockPoisoned("rwlock poisoned during register".into()))?;
        if plugins.remove(name).is_some() {
            Ok(())
        } else {
            Err(RegistryError::NotFound(name.to_string()))
        }
    }

    /// 获取插件的版本信息
    ///
    /// 预留 API（Plan 10+ 管理面将使用），当前零外部调用，禁止删除。
    #[allow(dead_code)]
    pub fn version(&self, name: &str) -> Option<(u32, u32, u32)> {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in version; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        plugins.get(name).map(|p| p.version())
    }

    /// 获取插件分类
    ///
    /// 预留 API（Plan 10+ 管理面将使用），当前零外部调用，禁止删除。
    #[allow(dead_code)]
    pub fn category_of(&self, name: &str) -> Option<PluginCategory> {
        let guard = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => {
                tracing::error!(
                    "L2: plugin registry read lock poisoned in category_of; recovering inner state"
                );
                poisoned.into_inner()
            }
        };
        guard.get(name).map(|p| p.category())
    }

    /// 查询某存储引擎类型是否已注册（不创建后端）。
    ///
    /// 供 builder 校正默认引擎：PluginConfig 禁用某引擎插件时（如 pax_enabled=false），
    /// 默认引擎须回退到仍可用的引擎，而不是创建时才报"未注册"。
    pub fn has_engine(&self, engine_type: &str) -> bool {
        let Ok(guard) = self.plugins.read() else {
            return false;
        };
        guard.values().any(|plugin| {
            plugin.category() == PluginCategory::Storage
                && plugin
                    .as_storage_engine()
                    .is_some_and(|se| se.engine_type() == engine_type)
        })
    }

    /// 按引擎类型查找存储引擎插件，并创建内存后端。
    pub fn create_memory_backend_by(
        &self,
        engine_type: &str,
    ) -> crate::error::PksResult<Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        let guard = self
            .plugins
            .read()
            .map_err(|_| crate::error::PksError::DatabaseError("registry lock poisoned".into()))?;
        for plugin in guard.values() {
            if plugin.category() == PluginCategory::Storage
                && let Some(se) = plugin.as_storage_engine()
                && se.engine_type() == engine_type
            {
                return se.create_memory_backend();
            }
        }
        Err(crate::error::PksError::DatabaseError(format!(
            "存储引擎 '{engine_type}' 未注册"
        )))
    }

    /// 按引擎类型查找存储引擎插件，并创建持久化后端。
    pub fn create_persistent_backend_by(
        &self,
        engine_type: &str,
        path: &std::path::Path,
    ) -> crate::error::PksResult<Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        let guard = self
            .plugins
            .read()
            .map_err(|_| crate::error::PksError::DatabaseError("registry lock poisoned".into()))?;
        for plugin in guard.values() {
            if plugin.category() == PluginCategory::Storage
                && let Some(se) = plugin.as_storage_engine()
                && se.engine_type() == engine_type
            {
                return se.create_persistent_backend(path);
            }
        }
        Err(crate::error::PksError::DatabaseError(format!(
            "存储引擎 '{engine_type}' 未注册"
        )))
    }

    /// 统一的存储后端创建入口（path=None → 内存，path=Some → 持久化）
    ///
    /// 委托给 create_memory_backend_by 或 create_persistent_backend_by，
    /// 避免调用方在 guard 作用域外持有存储引擎引用（铁律 9：真正修复借用问题）。
    /// 统一存储后端工厂入口（Option<Path> 自动分派 memory/persistent）。
    ///
    /// 预留 API：当前调用方直接用 create_memory_backend_by / create_persistent_backend_by
    /// 二分法（更明确），此统一入口待 Plan 10+ 动态路由场景启用。禁止删除。
    #[allow(dead_code)]
    pub fn create_storage_backend(
        &self,
        engine_type: &str,
        path: Option<&std::path::Path>,
    ) -> crate::error::PksResult<Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        if let Some(p) = path {
            self.create_persistent_backend_by(engine_type, p)
        } else {
            self.create_memory_backend_by(engine_type)
        }
    }
}
