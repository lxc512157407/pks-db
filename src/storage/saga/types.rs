//! Saga 数据类型（Plan34 S3-b 预清：已下沉 pks-common，原位 re-export
//! 保持 `super::types::X` / `crate::storage::saga::types::X` /
//! `crate::storage::saga::SagaStep`（经 saga/mod.rs）零改动）。

pub use pks_common::saga_types::{SagaResult, SagaStep, SagaStepResult};
