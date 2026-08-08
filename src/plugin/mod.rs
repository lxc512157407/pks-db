//! 插件化架构模块
//!
//! PKS-DB 的核心扩展机制，所有核心能力（协议、存储、索引、安全等）
//! 均通过 Plugin trait 抽象，由 PluginRegistry 统一注册和管理。
//!
//! 设计原则：
//! - trait 先行：新增能力先定义 trait，再写实现
//! - 静态注册：当前阶段不做 .so/.dll 动态加载
//! - 垂直组合：先内部 trait 组合，再考虑跨系统联邦
//! - 版本声明：每个插件必须声明版本，registry 检测冲突
//!
//! 论文参考：Anarchy in the Database (PVLDB 2025)

pub mod embedding;
pub mod embedding_impl;
pub mod index;
pub mod index_impl;
pub mod observability;
pub mod optimizer;
pub mod protocol;
pub mod registry;
pub mod security;
pub mod storage;
pub mod types;

pub use embedding::{ContentType, EmbeddingPlugin, EmbeddingPluginConfig};
pub use embedding_impl::{
    CohereEmbeddingPlugin, OllamaEmbeddingPlugin, OpenAIEmbeddingPlugin, TongyiEmbeddingPlugin,
    VolcEngineEmbeddingPlugin, ZhipuEmbeddingPlugin,
};
pub use index::IndexPlugin;
pub use index::{IndexCapability, IndexHit, IndexQuery};
#[cfg(feature = "spatial")]
pub use index_impl::RTreeIndexPlugin;
pub use observability::ObservabilityPlugin;
pub use protocol::DsqpProtocolPlugin;
pub use registry::{Plugin, PluginRegistry};
pub use security::SmCryptoPlugin;
pub use storage::{BitcaskEnginePlugin, PaxEnginePlugin, StorageEnginePlugin};
pub use types::{PluginCategory, RegistryError, is_valid_plugin_name};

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
