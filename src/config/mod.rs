//! PKS-DB 统一配置系统 —— Plan34 S5-批A0 后的薄转发层
//!
//! 配置域已整体迁 `pks-config`（crates/pks-config，16 文件 5.0K 行），
//! 此处保持全库 `crate::config::X` / `pks_db::config::X` 引用零改动。
//! 符号面按全库消费实测转发：PksConfig/Cluster*（engine·mcp 面）、
//! Audit/Storage/ObjectStore/Bitcask/Plugin 子配置（subconfigs）、
//! ConfigHierarchy/ConfigOverride 族（tests/ 面）、env_override 模块。

pub use pks_config::cluster::{ClusterConfigSection, ClusterMode, NodeConfigEntry};
pub use pks_config::env_override;
pub use pks_config::hierarchy::ConfigHierarchy;
pub use pks_config::r#override::{
    BitcaskConfigOverride, Bm25ConfigOverride, ConfigOverride, HnswConfigOverride,
    LearningConfigOverride, PluginConfigOverride, SecurityConfigOverride,
    SemanticCacheConfigOverride,
};
pub use pks_config::subconfigs::*;
pub use pks_config::{
    ConfigApplyReport, ConfigFieldFailure, PKS_CONFIG_VERSION, PksConfig, diff_config_fields,
};
