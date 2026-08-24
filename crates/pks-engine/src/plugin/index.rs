//! 索引插件 trait（Plan34 #4 补刀：trait 定义已迁 pks-plugin-core——
//! TypedColumn 下沉 pks-common 后本 trait 零根包依赖；此处薄 re-export
//! 保持全库 `crate::plugin::IndexPlugin` 路径零改动）。
//! index_impl（rtree 等具体实现）留根包（依赖 storage::rtree 实现域）。

pub use pks_plugin_core::index::*;
