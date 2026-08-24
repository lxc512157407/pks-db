//! DSQP v1.5 响应核心（Plan34：已下沉 pks_common::protocol_types::response，
//! 原位 re-export 保持 `crate::protocol::DsqpResponse` 与构造器
//! ok/err/ok_empty/err_simple/from_error 零改动。）

pub use pks_common::protocol_types::response::*;
