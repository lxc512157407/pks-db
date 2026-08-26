//! DSQP 协议核心类型族（Plan34 S3-b/S4 解锁批：自 src/protocol/ 下沉）
//!
//! 纯 serde 数据契约（DsqpOperation/DsqpRequest/DsqpResponse + 分页/聚合/
//! 错误码/警告族）。原位 src/protocol/*.rs 改 re-export shim，全库
//! `crate::protocol::X` 引用零改动。
//!
//! 依赖面（下沉时点）：全部类型已在 pks-common 内——SagaStep/PipelineStep
//! （saga_types/pipeline_types，S3-b 预清）、PksError（error）。零外部依赖。

pub mod filter;
pub mod operation;
pub mod request;
pub mod response;
pub mod response_batch;
pub mod response_error;
pub mod response_error_code;
pub mod response_warning;
pub mod types;
pub mod update_operations;

pub use filter::{FilterOp, parse_filter};
pub use operation::DsqpOperation;
pub use request::{is_valid_why_label, DsqpRequest, RequestBudget, RequestMeta, UpdateMode};
pub use response::DsqpResponse;
pub use response_batch::{DsqpBatchTransaction, DsqpInteractiveTransaction};
pub use response_error::{DsqpError, DsqpSuggestion};
pub use response_error_code::DsqpErrorCode;
pub use response_warning::DsqpWarning;
pub use types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
pub use update_operations::parse_update_operation;
