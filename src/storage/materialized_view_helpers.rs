//! 物化视图增量维护辅助（Plan34 S3-e 迁至 `pks-matview` crate；本文件为薄
//! re-export shim，保持全库 `crate::storage::materialized_view_helpers` 零改动）。
//! 当前库内无直接消费者（迁移已完成），shim 保留作路径兼容锚点。

#[allow(unused_imports)]
pub use pks_matview::materialized_view_helpers::*;
