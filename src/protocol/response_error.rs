//! DSQP v1.5 结构化错误与智能修正建议（Plan34：已下沉
//! pks_common::protocol_types::response_error，原位 re-export 保持
//! `crate::protocol::response_error::X` 零改动。）

pub use pks_common::protocol_types::response_error::*;
