//! 审计日志域（Plan34 #12 破环批次B：自 src/protocol/ 整体挪入）
//!
//! 真身是横切持久化服务（StorageBackend 写 `__audit_log` 系统表 + channel
//! 后台 writer），非 DSQP 线协议——protocol→storage 的 4 处生产依赖全部
//! 来自本域，归位 executor 后环断。原位 src/protocol/mod.rs 留 re-export
//! shim，engine/executor/hooks 消费者 `crate::protocol::audit_log::X`
//! 零改动（终态 S4 随 pks-executor crate 走）。

pub mod audit_log;
pub mod audit_log_helpers;
pub mod audit_table;

pub use audit_log::{AuditEntry, AuditInput, AuditLogManager};
pub use audit_table::{SYS_AUDIT_LOG, ensure_audit_log_table};

#[cfg(test)]
mod audit_log_helpers_tests;
#[cfg(test)]
mod audit_log_tests;
