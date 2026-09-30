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
pub trait Plugin: Send + Sync + 'static {
    /// 插件唯一名称，格式 "<category>:<vendor>.<name>"（如 "protocol:pks.dsqp"、"storage:pks.bitcask"）
    fn name(&self) -> &str;

    /// 语义化版本 (major, minor, patch)
    fn version(&self) -> (u32, u32, u32);

    /// 插件分类
    fn category(&self) -> PluginCategory;

    /// 如果此插件也是 Embedding 插件，返回 EmbeddingPlugin 引用。
    /// 默认返回 None（非 Embedding 插件）。
    /// 子 trait 实现者应重写此方法返回 Some(self)。
    fn as_embedding_plugin(&self) -> Option<&dyn crate::embedding::EmbeddingPlugin> {
        None
    }

    /// 存储引擎插件的型擦除通道（Plan34 破环#4；S4-批A 注释更新）。
    ///
    /// 目标 trait 型 StorageEnginePlugin 已入本 crate（storage_engine.rs），
    /// 但根包 PluginRegistryExt 的存储工厂经 downcast 恢复具体插件类型，
    /// Any 通道保留；实现域插件覆写此方法返回 Some(self)。
    /// 默认 None（非存储引擎插件无需覆写）。
    fn as_storage_engine_any(&self) -> Option<&dyn std::any::Any> {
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

/// 正常路径 + 冲突/校验错误路径的补充测试（与上方 poisoned-lock 测试互补）。
#[cfg(test)]
mod registry_normal_path_tests {
    use super::{Plugin, PluginCategory, PluginRegistry, RegistryError};
    use crate::types::is_valid_plugin_name;
    use std::sync::Arc;

    struct StubPlugin {
        name: &'static str,
        version: (u32, u32, u32),
        category: PluginCategory,
    }

    impl Plugin for StubPlugin {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> (u32, u32, u32) {
            self.version
        }
        fn category(&self) -> PluginCategory {
            self.category
        }
    }

    fn index_plugin(name: &'static str, version: (u32, u32, u32)) -> Arc<dyn Plugin> {
        Arc::new(StubPlugin {
            name,
            version,
            category: PluginCategory::Index,
        })
    }

    #[test]
    fn register_then_query_lifecycle() {
        let reg = PluginRegistry::new();
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("register should succeed");

        assert_eq!(reg.count(), 1);
        assert!(reg.contains("index:pks.alpha"));
        assert!(!reg.contains("index:pks.missing"));
        assert_eq!(reg.version("index:pks.alpha"), Some((1, 0, 0)));
        assert_eq!(reg.version("index:pks.missing"), None);
        assert_eq!(reg.category_of("index:pks.alpha"), Some(PluginCategory::Index));
        assert!(reg.get("index:pks.alpha").is_some());
        assert!(reg.get("index:pks.missing").is_none());
        assert_eq!(reg.list(), vec!["index:pks.alpha".to_string()]);

        reg.unregister("index:pks.alpha").expect("unregister should succeed");
        assert_eq!(reg.count(), 0);
        assert!(!reg.contains("index:pks.alpha"));
    }

    #[test]
    fn register_same_name_same_version_is_idempotent() {
        let reg = PluginRegistry::new();
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("first register should succeed");
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("same-version re-register should be idempotent");
        assert_eq!(reg.count(), 1, "幂等注册不应增加条目");
    }

    #[test]
    fn register_same_name_diff_version_conflicts() {
        let reg = PluginRegistry::new();
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("first register should succeed");
        let err = reg
            .register(index_plugin("index:pks.alpha", (2, 0, 0)))
            .expect_err("version conflict should be rejected");
        match err {
            RegistryError::NameConflict(name, existing, incoming) => {
                assert_eq!(name, "index:pks.alpha");
                assert_eq!(existing, (1, 0, 0));
                assert_eq!(incoming, (2, 0, 0));
            }
            other => panic!("应返回 NameConflict，实际 {other:?}"),
        }
        assert_eq!(reg.version("index:pks.alpha"), Some((1, 0, 0)), "冲突后保留原版本");
    }

    #[test]
    fn plugin_name_format_validation() {
        // 名称校验层（register 的前置检查）：合法/非法矩阵
        assert!(!is_valid_plugin_name(""));
        assert!(!is_valid_plugin_name("bare_name"));
        assert!(!is_valid_plugin_name("unknown:pks.alpha"));
        assert!(!is_valid_plugin_name("index:no-dot"));
        assert!(!is_valid_plugin_name("index:PKS.alpha"));
        assert!(is_valid_plugin_name("index:pks.alpha"));
        assert!(is_valid_plugin_name("storage:pks.bitcask"));
        assert!(is_valid_plugin_name("embedding:vendor0.my_plugin_2"));
    }

    #[test]
    fn unregister_missing_returns_not_found() {
        let reg = PluginRegistry::new();
        let err = reg
            .unregister("index:pks.ghost")
            .expect_err("unregister missing should fail");
        assert!(matches!(err, RegistryError::NotFound(_)));
    }

    #[test]
    fn category_query_partitions_plugins() {
        let reg = PluginRegistry::new();
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("register alpha");
        reg.register(index_plugin("index:pks.beta", (1, 2, 3)))
            .expect("register beta");
        reg.register(Arc::new(StubPlugin {
            name: "storage:pks.gamma",
            version: (0, 9, 0),
            category: PluginCategory::Storage,
        }))
        .expect("register gamma");

        let mut index_names = reg.get_by_category(PluginCategory::Index);
        index_names.sort();
        assert_eq!(
            index_names,
            vec!["index:pks.alpha".to_string(), "index:pks.beta".to_string()]
        );
        assert_eq!(reg.get_by_category(PluginCategory::Storage).len(), 1);
        assert!(reg.get_by_category(PluginCategory::Protocol).is_empty());
        assert_eq!(reg.count(), 3);
    }

    #[test]
    fn for_each_visits_all_plugins() {
        let reg = PluginRegistry::new();
        reg.register(index_plugin("index:pks.alpha", (1, 0, 0)))
            .expect("register alpha");
        reg.register(index_plugin("index:pks.beta", (1, 0, 0)))
            .expect("register beta");

        let mut names: Vec<String> = Vec::new();
        reg.for_each_plugin(|p| names.push(p.name().to_string()));
        names.sort();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"index:pks.alpha".to_string()));
        assert!(names.contains(&"index:pks.beta".to_string()));
    }

    #[test]
    fn default_is_empty_registry() {
        let reg = PluginRegistry::default();
        assert_eq!(reg.count(), 0);
        assert!(reg.list().is_empty());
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

    // Plan34 破环#4：with_defaults/from_config/register_core_plugins 三个具体
    // 插件装配方法移至根包 extension（注册 DsqpProtocolPlugin 等根包实现域
    // 插件），见根包 src/plugin/mod.rs 的 PluginRegistryExt。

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
                plugin_name = %name,
                "plugin name violates iron rule 25 format (category:vendor.name), will be blocked in CI"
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

    /// 按名称获取插件共享引用（Plan34 破环#4：extension trait 的工厂方法
    /// 需要按名取插件；锁中毒恢复与 get_by_category 同策略）。
    pub fn get(&self, name: &str) -> Option<Arc<dyn Plugin>> {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => poisoned.into_inner(),
        };
        plugins.get(name).cloned()
    }

    /// 遍历全部已注册插件（Plan34 破环#4：extension 工厂按引擎类型扫描用）。
    pub fn for_each_plugin<F: FnMut(&Arc<dyn Plugin>)>(&self, mut f: F) {
        let plugins = match self.plugins.read() {
            Ok(p) => p,
            Err(poisoned) => poisoned.into_inner(),
        };
        for plugin in plugins.values() {
            f(plugin);
        }
    }

    // Plan34 破环#4：has_engine/create_memory_backend_by/create_persistent_
    // backend_by/create_storage_backend 四个存储工厂方法依赖
    // StorageEnginePlugin（根包实现域 trait），移至根包 extension trait。

}
