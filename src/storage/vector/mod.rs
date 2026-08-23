//! 向量检索域 — Plan34 S3-a1 后的根包侧布局
//!
//! vector 全树已迁 crates/pks-vector；本模块为其薄 re-export 门面，
//! 保持全库 `crate::storage::vector::` 引用零改动。distance 底座与
//! DistanceMetric（pks_common::types）经 pks-vector 原位 re-export 透传。

pub use pks_vector::vector::*;
