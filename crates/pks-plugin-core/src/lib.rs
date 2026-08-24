//! pks-plugin-core — PKS-DB 插件系统契约层（Plan34 S1 破环#4）
//!
//! 内容：Plugin 基础 trait + PluginRegistry + 各能力 trait
//! （DsqpProtocolPlugin 协议/SecurityPlugin 安全/ObservabilityPlugin 可观测/
//! OptimizerPlugin 优化器/EmbeddingPlugin 向量化）。
//! 仅依赖 pks-common（error/配置类型）与 tracing。
//!
//! 留根包（实现域，src/plugin/）：storage.rs（BitcaskEnginePlugin/PaxEnginePlugin，
//! 依赖具体后端）、index.rs（IndexPlugin，依赖 TypedColumn 列存内核类型）、
//! embedding_impl（reqwest/http 实现）、index_impl、全部 *_tests.rs。
//! StorageBackend trait 依赖列存内核类型（ColumnarChunk/RangeHint/SealedRegionMeta），
//! 按 Plan34 终态裁定随 pks-storage 留根包，不入契约 crate；
//! Plugin 的 storage/index finder 与注册中心工厂方法经根包
//! `PluginExt`/`PluginRegistryExt` extension trait 补回（plugin/mod.rs）。
//! 根包经 `pub use pks_plugin_core::...` 别名保持全库 `crate::plugin::` 零改动。

pub mod embedding;
pub mod index;
pub mod observability;
pub mod optimizer;
pub mod protocol;
pub mod registry;
pub mod security;
pub mod types;

pub use embedding::{ContentType, EmbeddingPlugin, EmbeddingPluginConfig};
pub use observability::ObservabilityPlugin;
pub use protocol::DsqpProtocolPlugin;
pub use registry::{Plugin, PluginRegistry};
pub use security::SmCryptoPlugin;
pub use types::{PluginCategory, RegistryError, is_valid_plugin_name};
