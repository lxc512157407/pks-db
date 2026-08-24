/// 审计日志域（Plan34 #12 破环批次B：已挪 src/executor/audit/——真身是
/// 横切持久化服务而非线协议，protocol→storage 生产依赖全部来自该域）。
/// 原位 re-export 保持全库 `crate::protocol::audit_log::X` 零改动。
pub use crate::executor::audit::audit_log;
pub use crate::executor::audit::audit_log_helpers;
pub use crate::executor::audit::audit_table;
// Plan34 S3-b：validate/rate_limiter/idempotency_cache/system_tables 四个实文件
// 已迁 crates/pks-protocol（DSQP 线协议运行件），本模块保留纯转发层——
// `crate::protocol::validate::X` 等全库路径零改动。
pub use pks_protocol::idempotency_cache;
pub mod event;
pub mod filter;
pub mod operation;
mod operation_helpers;
#[cfg(test)]
mod protocol_fuzz_corpus_supplement_tests;
pub use pks_protocol::rate_limiter;
pub mod request;
pub mod response;
pub mod response_batch;
pub mod response_builders;
pub mod response_error;
pub mod response_error_code;
pub mod response_warning;
/// 系统不可变表保护机制（append-only 系统表清单 + 校验 helper）。
pub use pks_protocol::system_tables;
pub mod types;
pub mod update_operations;
pub use pks_protocol::validate;

// Re-export all public types so external `use crate::protocol::X` still works
pub use event::{ChangeEvent, ChangeEventType};
pub use filter::{FilterOp, parse_filter, parse_update_operation};
pub use idempotency_cache::{IdempotencyCache, IdempotencyCacheConfig, IdempotencyHit};
pub use operation::DsqpOperation;
pub use rate_limiter::{RateLimitConfig, RateLimiter};
pub use request::DsqpRequest;
pub use response::DsqpResponse;
pub use response_batch::{DsqpBatchTransaction, DsqpInteractiveTransaction};
pub use response_error::{DsqpError, DsqpSuggestion};
pub use response_error_code::DsqpErrorCode;
pub use response_warning::DsqpWarning;
pub use system_tables::{IMMUTABLE_TABLES, is_immutable_table, is_op_allowed_on_immutable};
pub use types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
pub use validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};

#[cfg(test)]

#[cfg(test)]
mod round40_security_hunt_hardening_tests;

#[cfg(test)]
mod round05_filter_injection_tests;

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]
mod protocol_event_tests;

#[cfg(test)]
mod protocol_exception_tests;

#[cfg(test)]
mod protocol_filter_boundary_tests;

#[cfg(test)]
mod protocol_filter_bug_verification_tests;

#[cfg(test)]
mod protocol_filter_core_bug_verification_tests;

#[cfg(test)]
mod protocol_filter_edge_cases_tests;

#[cfg(test)]
mod protocol_filter_invariant_tests;

#[cfg(test)]
mod protocol_filter_tests;

#[cfg(test)]
mod protocol_final_coverage_tests;

#[cfg(test)]
mod protocol_fuzz_corpus_tests;

#[cfg(test)]
mod protocol_mod_tests;

#[cfg(test)]
mod protocol_operation_boundary_tests;

#[cfg(test)]
mod protocol_operation_helpers_tests;

#[cfg(test)]
mod protocol_operation_tests;

#[cfg(test)]
mod protocol_request_tests;

#[cfg(test)]
mod protocol_request_helper_tests;

#[cfg(test)]
mod protocol_response_batch_invariant_tests;

#[cfg(test)]
mod protocol_response_batch_tests;

#[cfg(test)]
mod protocol_response_builders_tests;

#[cfg(test)]
mod protocol_response_error_boundary_tests;

#[cfg(test)]
mod protocol_response_error_code_tests;

#[cfg(test)]
mod protocol_error_code_complete_tests;

#[cfg(test)]
mod protocol_response_error_tests;

#[cfg(test)]
mod protocol_response_warning_tests;

#[cfg(test)]
mod protocol_response_method_tests;

#[cfg(test)]
mod protocol_types_invariant_tests;

#[cfg(test)]
mod protocol_types_tests;

#[cfg(test)]
mod protocol_boundary_bug_hunt_tests;

#[cfg(test)]
mod protocol_boundary_simple_tests;

#[cfg(test)]
mod protocol_bug_hunt_minimal;

#[cfg(test)]
mod protocol_boundary_tests;

