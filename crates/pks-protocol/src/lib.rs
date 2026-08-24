//! pks-protocol — PKS-DB DSQP 线协议运行件（Plan34 S3-b 自 root `src/protocol` 迁出）
//!
//! 定位：DSQP 线协议的校验（validate）/限流（rate_limiter）/幂等缓存
//! （idempotency_cache）/系统表保护（system_tables）运行件。
//! 协议数据类型本体在 [`pks_common::protocol_types`]（#12 破环批次A 起下沉），
//! 本 crate 转发之，使随迁模块的 `super::operation::X` 与随迁测试的
//! `crate::DsqpResponse` 等既有路径零改动。

pub mod idempotency_cache;
pub mod rate_limiter;
pub mod system_tables;
pub mod validate;

// 协议类型模块转发（pks_common::protocol_types）——crate 内 super:: 路径依赖
pub use pks_common::protocol_types::operation;
pub use pks_common::protocol_types::request;
pub use pks_common::protocol_types::response;
pub use pks_common::protocol_types::response_error_code;
pub use pks_common::protocol_types::types;

// 常用符号 re-export（与 root src/protocol/mod.rs 转发面对齐）
pub use pks_common::protocol_types::operation::DsqpOperation;
pub use pks_common::protocol_types::request::DsqpRequest;
pub use pks_common::protocol_types::response::DsqpResponse;
pub use pks_common::protocol_types::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
pub use idempotency_cache::{IdempotencyCache, IdempotencyCacheConfig, IdempotencyHit};
pub use rate_limiter::{RateLimitConfig, RateLimiter};
pub use system_tables::{IMMUTABLE_TABLES, is_immutable_table, is_op_allowed_on_immutable};
pub use validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};

#[cfg(test)]
mod idempotency_cache_tests;
#[cfg(test)]
mod rate_limiter_tests;
#[cfg(test)]
mod validate_coverage_tests;
