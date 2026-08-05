pub mod audit_log;
/// 🟠-1（07-protocol）：审计日志文件持久化（JSONL）。默认禁用，由 AuditConfig.enabled 开启。
pub mod audit_log_persist;
/// DSQP protocol v0.5 -- Dynamic Static Query Protocol
pub mod audit_log_helpers;
pub mod event;
pub mod filter;
pub mod idempotency_cache;
pub mod operation;
mod operation_helpers;
pub mod rate_limiter;
pub mod request;
pub mod response;
pub mod response_batch;
pub mod response_builders;
pub mod response_error;
pub mod response_error_code;
pub mod response_warning;
pub mod types;
pub mod update_operations;
pub mod validate;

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
pub use types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
pub use validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};

#[cfg(test)]
mod bughunt02_protocol_boundary_tests;

#[cfg(test)]
mod round40_security_hunt_hardening_tests;

#[cfg(test)]
mod round05_filter_injection_tests;

#[cfg(test)]
mod protocol_audit_log_helpers_tests;

#[cfg(test)]
mod protocol_audit_log_tests;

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
mod protocol_validate_coverage_tests;

#[cfg(test)]
mod rate_limiter_tests;

#[cfg(test)]
mod idempotency_cache_tests;

#[cfg(test)]
mod protocol_boundary_bug_hunt_tests;

#[cfg(test)]
mod protocol_boundary_simple_tests;

#[cfg(test)]
mod protocol_bug_hunt_minimal;
