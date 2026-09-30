//! 插件化架构模块 —— Plan34 S1 破环#4 后的根包侧布局
//!
//! - `pks_plugin_core`（crates/pks-plugin-core）：契约层——Plugin trait +
//!   PluginRegistry + 能力 trait（协议/安全/可观测/优化器/Embedding）+
//!   StorageEnginePlugin trait + PluginExt finder（S4-批A 随 StorageBackend/
//!   TypedColumn 契约化彻底零实现域依赖，随之入契约 crate）。已下沉。
//! - 本模块：实现域——storage.rs（Bitcask/Pax 具体引擎插件 + PluginRegistryExt
//!   装配/存储工厂，依赖 crate::config 与实现域后端）、index_impl（薄 shim，
//!   RTreeIndexPlugin 已迁 pks-spatial）+ 全部测试。
//!
//! `PluginRegistryExt` extension trait 补回 PluginRegistry 的核心插件装配/
//! 存储工厂方法——它们依赖本包实现域插件类型，调用面
//! `use crate::plugin::PluginRegistryExt` 不变。

// Plan34 S3-a2：embedding_impl 已迁 crates/pks-graph，模块别名保持
// 全库 `crate::plugin::embedding_impl::X` 路径零改动
pub use pks_graph::plugin::embedding_impl;
pub mod index;
pub mod index_impl;
pub mod storage;

// 模块级 re-export：全库 `crate::plugin::registry::X` 等模块路径引用零改动
pub use pks_plugin_core::embedding;
pub use pks_plugin_core::observability;
pub use pks_plugin_core::protocol;
pub use pks_plugin_core::registry;
pub use pks_plugin_core::security;
pub use pks_plugin_core::types;

pub use pks_plugin_core::registry::{Plugin, PluginRegistry};
pub use pks_plugin_core::types::{PluginCategory, RegistryError, is_valid_plugin_name};
pub use pks_plugin_core::embedding::{ContentType, EmbeddingPlugin, EmbeddingPluginConfig};
pub use pks_plugin_core::protocol::DsqpProtocolPlugin;
pub use pks_plugin_core::security::SmCryptoPlugin;
pub use pks_plugin_core::observability::ObservabilityPlugin;

pub use index::IndexPlugin;
pub use index::{IndexCapability, IndexHit, IndexQuery};
#[cfg(feature = "spatial")]
pub use index_impl::RTreeIndexPlugin;
pub use storage::{BitcaskEnginePlugin, PaxEnginePlugin};
pub use pks_plugin_core::StorageEnginePlugin;
pub use pks_plugin_core::PluginExt;
pub use pks_graph::plugin::embedding_impl::{
    CohereEmbeddingPlugin, OllamaEmbeddingPlugin, OpenAIEmbeddingPlugin, TongyiEmbeddingPlugin,
    VolcEngineEmbeddingPlugin, ZhipuEmbeddingPlugin,
};

/// Plan34 破环#4 + S4-批A：Plugin trait finder trait（PluginExt）与
/// StorageEnginePlugin trait 均已契约化入 pks_plugin_core（ext.rs/
/// storage_engine.rs）；此处保留具体引擎插件的 PluginExt impl
/// （impl 跟随具体类型走，具体插件在实现域）。
///
/// RTreeIndexPlugin 的 PluginExt impl 随其本体在 pks-spatial（spatial feature）。
impl PluginExt for BitcaskEnginePlugin {
    fn as_storage_engine(&self) -> Option<&dyn StorageEnginePlugin> {
        Some(self)
    }
}

impl PluginExt for PaxEnginePlugin {
    fn as_storage_engine(&self) -> Option<&dyn StorageEnginePlugin> {
        Some(self)
    }
}

/// 从契约层 Any 通道恢复 `&dyn StorageEnginePlugin`（Plan34 破环#4）。
///
/// 实现域插件以 `Some(self)` 覆写 `Plugin::as_storage_engine_any`；
/// downcast 失败 = 覆写与实现域 impl 不配套（代码 Bug），返回 None 按未注册处理。
fn downcast_storage_engine(any: &dyn std::any::Any) -> Option<&dyn StorageEnginePlugin> {
    if let Some(p) = any.downcast_ref::<BitcaskEnginePlugin>() {
        return Some(p);
    }
    if let Some(p) = any.downcast_ref::<PaxEnginePlugin>() {
        return Some(p);
    }
    None
}

/// 核心插件注册（初始化阶段专用的断言式注册）。
///
/// 仅用于 `with_defaults` 内部，注册编译时已知的核心插件。
/// 失败 = 代码 Bug（插件名冲突/格式错误），非运行时可恢复错误。
#[inline]
fn register_core_plugin_for_init(
    registry: &PluginRegistry,
    plugin: std::sync::Arc<dyn Plugin>,
    name: &'static str,
) {
    // B123: 核心插件注册失败应 panic，这些是编译时已知的内部插件
    // 名称冲突意味着代码 bug，非运行时可恢复
    registry
        .register(plugin)
        .unwrap_or_else(|e| panic!("B123: 核心插件 {} 注册失败（不应发生）: {}", name, e));
}

/// 单个核心插件注册（容错：失败记 error 继续，不中断其余插件）。
///
/// Plan34 破环#4：原为 PluginRegistry 私有方法，随装配逻辑移出契约 crate。
fn register_core_plugin(registry: &PluginRegistry, plugin: std::sync::Arc<dyn Plugin>, name: &str) {
    if let Err(e) = registry.register(plugin) {
        tracing::error!(plugin = %name, error = ?e, "core plugin registration failed");
    }
}

/// Plan34 破环#4：PluginRegistry 的实现域扩展（核心插件装配 + 存储工厂）。
///
/// 原为 PluginRegistry 内建方法；因依赖根包实现域插件与 StorageEnginePlugin，
/// 随契约下沉移到这里。调用面 `use crate::plugin::PluginRegistryExt` 后
/// `registry.with_defaults()` 等行为不变。
pub trait PluginRegistryExt {
    /// 使用默认核心插件预填充。
    fn with_defaults(&self) -> &Self;

    /// 根据配置启用/禁用核心插件构建注册中心。
    fn from_config_ext(config: &crate::config::PluginConfig) -> PluginRegistry;

    /// 按配置在当前注册中心上注册核心插件。
    fn register_core_plugins(&self, config: &crate::config::PluginConfig);

    /// 查询某存储引擎类型是否已注册（不创建后端）。
    fn has_engine(&self, engine_type: &str) -> bool;

    /// 按引擎类型查找存储引擎插件，并创建内存后端。
    fn create_memory_backend_by(
        &self,
        engine_type: &str,
    ) -> crate::error::PksResult<std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>>;

    /// 按引擎类型查找存储引擎插件，并创建持久化后端。
    fn create_persistent_backend_by(
        &self,
        engine_type: &str,
        path: &std::path::Path,
    ) -> crate::error::PksResult<std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>>;

    /// 统一的存储后端创建入口（path=None → 内存，path=Some → 持久化）。
    fn create_storage_backend(
        &self,
        engine_type: &str,
        path: Option<&std::path::Path>,
    ) -> crate::error::PksResult<std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        if let Some(p) = path {
            self.create_persistent_backend_by(engine_type, p)
        } else {
            self.create_memory_backend_by(engine_type)
        }
    }
}

impl PluginRegistryExt for PluginRegistry {
    fn with_defaults(&self) -> &Self {
        // B123: 核心插件注册失败应 panic 而非静默继续，
        // 这些是编译时已知的内部插件，名称冲突意味着代码 bug
        register_core_plugin_for_init(self, Arc::new(DsqpProtocolPlugin), "DsqpProtocolPlugin");
        register_core_plugin_for_init(self, Arc::new(BitcaskEnginePlugin), "BitcaskEnginePlugin");
        register_core_plugin_for_init(self, Arc::new(PaxEnginePlugin), "PaxEnginePlugin");
        register_core_plugin_for_init(self, Arc::new(SmCryptoPlugin), "SmCryptoPlugin");
        #[cfg(feature = "spatial")]
        register_core_plugin_for_init(self, Arc::new(RTreeIndexPlugin::new_default()), "RTreeIndexPlugin");
        self
    }

    fn from_config_ext(config: &crate::config::PluginConfig) -> PluginRegistry {
        let registry = PluginRegistry::new();
        registry.register_core_plugins(config);
        registry
    }

    fn register_core_plugins(&self, config: &crate::config::PluginConfig) {
        if config.dsqp_enabled {
            register_core_plugin(self, Arc::new(DsqpProtocolPlugin), "DsqpProtocolPlugin");
        }
        if config.bitcask_enabled {
            register_core_plugin(self, Arc::new(BitcaskEnginePlugin), "BitcaskEnginePlugin");
        }
        if config.pax_enabled {
            register_core_plugin(self, Arc::new(PaxEnginePlugin), "PaxEnginePlugin");
        }
        if config.crypto_enabled {
            register_core_plugin(self, Arc::new(SmCryptoPlugin), "SmCryptoPlugin");
        }
    }

    fn has_engine(&self, engine_type: &str) -> bool {
        let mut found = false;
        self.for_each_plugin(|plugin| {
            if plugin.category() == PluginCategory::Storage
                && let Some(se) = plugin.as_storage_engine_any().and_then(downcast_storage_engine)
                && se.engine_type() == engine_type
            {
                found = true;
            }
        });
        found
    }

    fn create_memory_backend_by(
        &self,
        engine_type: &str,
    ) -> crate::error::PksResult<std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        let mut result = Err(crate::error::PksError::DatabaseError(
            pks_common::i18n::msg("storage engine '{0}' is not registered", &[engine_type]),
        ));
        self.for_each_plugin(|plugin| {
            if result.is_err()
                && plugin.category() == PluginCategory::Storage
                && let Some(se) = plugin.as_storage_engine_any().and_then(downcast_storage_engine)
                && se.engine_type() == engine_type
            {
                result = se.create_memory_backend();
            }
        });
        result
    }

    fn create_persistent_backend_by(
        &self,
        engine_type: &str,
        path: &std::path::Path,
    ) -> crate::error::PksResult<std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>> {
        let mut result = Err(crate::error::PksError::DatabaseError(
            pks_common::i18n::msg("storage engine '{0}' is not registered", &[engine_type]),
        ));
        self.for_each_plugin(|plugin| {
            if result.is_err()
                && plugin.category() == PluginCategory::Storage
                && let Some(se) = plugin.as_storage_engine_any().and_then(downcast_storage_engine)
                && se.engine_type() == engine_type
            {
                result = se.create_persistent_backend(path);
            }
        });
        result
    }
}

use std::sync::Arc;

#[cfg(test)]
#[path = "tests/embedding_plugin_boundary_tests.rs"]
mod embedding_plugin_boundary_tests;

#[cfg(test)]
#[path = "tests/embedding_plugin_response_parse_tests.rs"]
mod embedding_plugin_response_parse_tests;

#[cfg(test)]
#[path = "tests/embedding_plugin_tests.rs"]
mod embedding_plugin_tests;

#[cfg(test)]
#[path = "tests/plan0_plugin_anti_regression_tests.rs"]
mod plan0_plugin_anti_regression_tests;

#[cfg(test)]
#[path = "tests/plugin_integration_tests.rs"]
mod plugin_integration_tests;

#[cfg(test)]
#[path = "tests/plugin_protocol_tests.rs"]
mod plugin_protocol_tests;

#[cfg(test)]
#[path = "tests/plugin_registry_invariant_tests.rs"]
mod plugin_registry_invariant_tests;

#[cfg(test)]
#[path = "tests/plugin_registry_tests.rs"]
mod plugin_registry_tests;

/// 默认核心插件预填充（Plan34 破环#4：原 PluginRegistry::with_defaults 关联函数，
/// 因注册根包实现域插件移为根包自由函数）。
pub fn registry_defaults() -> PluginRegistry {
    let registry = PluginRegistry::new();
    PluginRegistryExt::with_defaults(&registry);
    registry
}
