//! 物化视图（Plan34 S3-e 迁至 `pks-matview` crate；本文件为薄 re-export
//! shim，保持全库 `crate::storage::materialized_view` 引用零改动）。

pub use pks_matview::materialized_view::*;
