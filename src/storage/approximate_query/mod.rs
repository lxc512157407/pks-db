//! 近似查询引擎（Plan34 S3-d 迁至 `pks-approx` crate；本文件为薄 re-export
//! shim，保持全库 `crate::storage::approximate_query::` 引用零改动）。

pub use pks_approx::approximate_query::*;
