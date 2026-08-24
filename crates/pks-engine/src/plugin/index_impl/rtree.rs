//! R-Tree 索引插件（Plan34 S4-批A：已下沉 pks-spatial/rtree_plugin.rs）
//!
//! 插件与 rtree 算法本体同域安家（S3-a3 rtree 本体已迁 pks-spatial）。
//! 此处薄 re-export 保持全库 `crate::plugin::RTreeIndexPlugin` /
//! `crate::plugin::index_impl::rtree::RTreeIndexPlugin` 路径零改动。

pub use pks_spatial::rtree_plugin::RTreeIndexPlugin;
