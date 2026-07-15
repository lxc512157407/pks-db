pub mod audit_log;
/// DSQP protocol v0.5 -- Dynamic Static Query Protocol
pub mod audit_log_helpers;
pub mod event;
pub mod filter;
pub mod operation;
mod operation_helpers;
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
pub use operation::DsqpOperation;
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
