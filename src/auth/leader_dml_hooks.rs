//! （Plan34 S4-1：本文件已挪至 `crates/pks-engine/src/hooks/write_logger.rs`——它是审计 logger
//! 插件设施（WriteLogger trait + AuditLogManagerLogger），依赖 audit_log，
//! 归 hooks 域而非 auth 域。原位 re-export 保持
//! `crate::auth::leader_dml_hooks::*` 与 `crate::auth::{WriteLogger, ...}`
//! 旧路径零改动。）
pub use crate::hooks::write_logger::*;
