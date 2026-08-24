//! pks-plugin-core — PKS-DB 插件系统契约层（Plan34 S1 破环#4）
//!
//! 内容：Plugin 基础 trait + PluginRegistry + 各能力 trait
//! （DsqpProtocolPlugin 协议/SecurityPlugin 安全/ObservabilityPlugin 可观测/
//! OptimizerPlugin 优化器/EmbeddingPlugin 向量化）。
//! 仅依赖 pks-common（error/配置类型）与 tracing。
//!
//! 留根包（实现域，src/plugin/）：storage.rs（BitcaskEnginePlugin/PaxEnginePlugin
//! 具体插件，依赖 pks-bitcask/pks-storage 后端）、embedding_impl（reqwest/http
//! 实现）、PluginRegistryExt（registry_defaults 装配，依赖 crate::config）、
//! 全部 *_tests.rs。
//! S3-a/S4-批A 演进：StorageBackend 已契约化入 pks-common，IndexPlugin 与
//! TypedColumn 已入本 crate/pks-common——StorageEnginePlugin trait（storage_engine.rs）
//! 与 PluginExt finder（ext.rs）随之彻底契约化入本 crate；根包 plugin/mod.rs
//! 原位 re-export 保 `crate::plugin::` 调用面零改动。
//! 根包经 `pub use pks_plugin_core::...` 别名保持全库 `crate::plugin::` 零改动。

pub mod embedding;
pub mod ext;
pub mod index;
pub mod observability;
pub mod optimizer;
pub mod protocol;
pub mod registry;
pub mod security;
pub mod storage_engine;
pub mod types;

pub use embedding::{ContentType, EmbeddingPlugin, EmbeddingPluginConfig};
pub use ext::PluginExt;
pub use storage_engine::StorageEnginePlugin;
pub use observability::ObservabilityPlugin;
pub use protocol::DsqpProtocolPlugin;
pub use registry::{Plugin, PluginRegistry};
pub use security::SmCryptoPlugin;
pub use types::{PluginCategory, RegistryError, is_valid_plugin_name};
