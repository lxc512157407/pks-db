//! 插件化架构模块 —— Plan34 S1 破环#4 后的根包侧布局
//!
//! - `pks_plugin_core`（crates/pks-plugin-core）：契约层——Plugin trait +
//!   PluginRegistry + 能力 trait（协议/安全/可观测/优化器/Embedding）。已下沉。
//! - 本模块：实现域——storage.rs（Bitcask/Pax 引擎插件）、index.rs（IndexPlugin，
//!   依赖列存 TypedColumn）、embedding_impl/index_impl（HTTP/RTree 实现）+ 全部测试。
//!
//! `PluginExt` extension trait 补回因契约下沉而移出的 Plugin trait finder
//! （as_storage_engine/as_index_plugin）与 PluginRegistry 的核心插件装配/存储工厂
//! 方法——它们依赖本包实现域类型，调用面 `use crate::plugin::PluginExt` 不变。

// Plan34 S3-a2：embedding_impl 已迁 crates/pks-graph，模块别名保持
// 全库 `crate::plugin::embedding_impl::X` 路径零改动
pub use pks_graph::plugin::embedding_impl;
pub mod index;
pub mod index_impl;
pub mod storage;

// 模块级 re-export：全库 `crate::plugin::registry::X` 等模块路径引用零改动
pub use pks_plugin_core::embedding;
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
pub use storage::{BitcaskEnginePlugin, PaxEnginePlugin, StorageEnginePlugin};
pub use pks_graph::plugin::embedding_impl::{
    CohereEmbeddingPlugin, OllamaEmbeddingPlugin, OpenAIEmbeddingPlugin, TongyiEmbeddingPlugin,
    VolcEngineEmbeddingPlugin, ZhipuEmbeddingPlugin,
};

/// Plan34 破环#4 trait 反转：Plugin 的实现域 finder（目标 trait 在本包）。
///
/// 原为 Plugin trait 内建方法；因 StorageEnginePlugin/IndexPlugin 依赖
/// StorageBackend 工厂/TypedColumn（实现域类型），随契约下沉移到这里。
/// 不做 blanket impl（dyn `Arc<dyn Plugin>` 上无法恢复根包 trait 对象），
/// 由各实现域插件显式 impl；调用面 `use crate::plugin::PluginExt` 后
/// `.as_storage_engine()`/`.as_index_plugin()` 行为不变。
pub trait PluginExt: pks_plugin_core::registry::Plugin {
    /// 如果此插件也是存储引擎，返回 StorageEnginePlugin 引用。
    fn as_storage_engine(&self) -> Option<&dyn StorageEnginePlugin> {
        None
    }

    /// 如果此插件也是索引插件，返回 IndexPlugin 引用。
    fn as_index_plugin(&self) -> Option<&dyn IndexPlugin> {
        None
    }
}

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

// RTreeIndexPlugin 的 PluginExt impl 随其本体在 index_impl/rtree.rs（spatial feature）。

// 非存储/索引插件显式采用 PluginExt 默认（finder 返回 None）——语义文档化，
// 同时保住「具体类型上 .as_storage_engine() 可调」的测试面。
impl PluginExt for DsqpProtocolPlugin {}
impl PluginExt for SmCryptoPlugin {}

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

/// 单个核心插件注册（容错：失败记 error 继续，不中断其余插件）。
///
/// Plan34 破环#4：原为 PluginRegistry 私有方法，随装配逻辑移出契约 crate。
fn register_core_plugin(registry: &PluginRegistry, plugin: std::sync::Arc<dyn Plugin>, name: &str) {
    if let Err(e) = registry.register(plugin) {
        tracing::error!("核心插件 {} 注册失败: {:?}", name, e);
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
        self.register(Arc::new(DsqpProtocolPlugin))
            .expect("B123: 核心插件 DsqpProtocolPlugin 注册失败（不应发生）");
        self.register(Arc::new(BitcaskEnginePlugin))
            .expect("B123: 核心插件 BitcaskEnginePlugin 注册失败（不应发生）");
        self.register(Arc::new(PaxEnginePlugin))
            .expect("B123: 核心插件 PaxEnginePlugin 注册失败（不应发生）");
        self.register(Arc::new(SmCryptoPlugin))
            .expect("B123: 核心插件 SmCryptoPlugin 注册失败（不应发生）");
        #[cfg(feature = "spatial")]
        self.register(Arc::new(RTreeIndexPlugin::new_default()))
            .expect("B123: 核心插件 RTreeIndexPlugin 注册失败（不应发生）");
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
        let mut result = Err(crate::error::PksError::DatabaseError(format!(
            "存储引擎 '{engine_type}' 未注册"
        )));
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
        let mut result = Err(crate::error::PksError::DatabaseError(format!(
            "存储引擎 '{engine_type}' 未注册"
        )));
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
mod embedding_plugin_boundary_tests;

#[cfg(test)]
mod embedding_plugin_response_parse_tests;

#[cfg(test)]
mod embedding_plugin_tests;

#[cfg(test)]
mod plan0_plugin_anti_regression_tests;

#[cfg(test)]
mod plugin_integration_tests;

#[cfg(test)]
mod plugin_protocol_tests;

#[cfg(test)]
mod plugin_registry_invariant_tests;

#[cfg(test)]
mod plugin_registry_tests;

/// 默认核心插件预填充（Plan34 破环#4：原 PluginRegistry::with_defaults 关联函数，
/// 因注册根包实现域插件移为根包自由函数）。
pub fn registry_defaults() -> PluginRegistry {
    let registry = PluginRegistry::new();
    PluginRegistryExt::with_defaults(&registry);
    registry
}
