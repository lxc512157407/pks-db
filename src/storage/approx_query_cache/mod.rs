//! 近似查询缓存（Plan34 S3-d 迁至 `pks-approx` crate；本文件为薄 re-export
//! shim，保持全库 `crate::storage::approx_query_cache::` 引用零改动）。

pub use pks_approx::approx_query_cache::*;
