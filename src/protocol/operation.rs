//! DSQP 操作枚举（Plan34：已下沉 pks_common::protocol_types::operation，
//! 原位 re-export 保持 `crate::protocol::operation::X` 与
//! `crate::protocol::DsqpOperation` 零改动——全库最广泛消费的协议类型之一。）

pub use pks_common::protocol_types::operation::*;
