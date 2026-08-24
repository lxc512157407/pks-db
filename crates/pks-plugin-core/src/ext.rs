//! PluginExt — Plugin trait 的实现域 finder 扩展
//!
//! 原为 Plugin trait 内建方法；因 finder 返回型 StorageEnginePlugin/IndexPlugin
//! 曾依赖实现域类型，随契约下沉（破环#4）移出。S4-批A：StorageEnginePlugin
//! trait 本体已随 StorageBackend 契约化入本 crate（storage_engine.rs），
//! PluginExt 随之彻底契约化。根包 `src/plugin/mod.rs` 原位 re-export 保
//! `crate::plugin::PluginExt` 调用面零改动。
//!
//! 不做 blanket impl（dyn `Arc<dyn Plugin>` 上无法恢复根包 trait 对象），
//! 由各实现域插件显式 impl。

use crate::index::IndexPlugin;
use crate::registry::Plugin;
use crate::storage_engine::StorageEnginePlugin;

pub trait PluginExt: Plugin {
    /// 如果此插件也是存储引擎，返回 StorageEnginePlugin 引用。
    fn as_storage_engine(&self) -> Option<&dyn StorageEnginePlugin> {
        None
    }

    /// 如果此插件也是索引插件，返回 IndexPlugin 引用。
    fn as_index_plugin(&self) -> Option<&dyn IndexPlugin> {
        None
    }
}

// 非存储/索引插件显式采用 PluginExt 默认（finder 返回 None）——语义文档化，
// 同时保住「具体类型上 .as_storage_engine() 可调」的测试面。
impl PluginExt for crate::protocol::DsqpProtocolPlugin {}
impl PluginExt for crate::security::SmCryptoPlugin {}
