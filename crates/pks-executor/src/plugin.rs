//! `crate::plugin` 别名模块（自 lib/mod.rs 内联块 1:1 下沉，路径零改动）。

// root crate::plugin → pks_plugin_core（契约）+ pks_graph（embedding_impl）
pub use pks_plugin_core::*;
pub use pks_plugin_core::index::*;
pub use pks_plugin_core::registry;
pub use pks_plugin_core::types;
pub use pks_plugin_core::embedding;
// embedding_impl 无门常编（pks-graph 侧无 cfg；auto_embed 的 ai-native 面依赖，
// root 时代 src/plugin/embedding_impl 同样无门）
pub use pks_graph::plugin::embedding_impl;
#[cfg(feature = "spatial")]
pub use pks_spatial::rtree_plugin::RTreeIndexPlugin;
