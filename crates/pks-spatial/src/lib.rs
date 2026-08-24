//! pks-spatial — PKS-DB 空间索引 crate（Plan34 S3-a3）
//!
//! 内容：rtree 模块整域迁入（src/storage/rtree → 本 crate，平铺布局不变）。
//! 根包 `src/storage/rtree/mod.rs` 薄 re-export shim 保持全库
//! `crate::storage::rtree::` 引用零改动。
//! 铁律：纯算法 crate，零业务域依赖。

pub mod rtree;
pub mod rtree_plugin;

pub use rtree_plugin::RTreeIndexPlugin;
