//! 插件化架构模块 —— Plan34 S5-批A 后的薄转发层
//!
//! plugin 实现域（storage/index/index_impl + PluginRegistryExt 装配面 + 测试）
//! 已随 engine 域迁 `pks-engine`（crates/pks-engine/src/plugin），此处保持
//! 全库 `crate::plugin::X` / `pks_db::plugin::X` 引用零改动。
//! 符号面按全库消费实测：PluginRegistry/PluginExt/registry_defaults/
//! StorageEnginePlugin/IndexPlugin/embedding_impl/security 子模块。

pub use pks_engine::plugin::*;
