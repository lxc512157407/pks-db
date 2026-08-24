//! （Plan34 S4-1：本模块已整体下沉 pks-auth crate，原位 re-export 保持
//! `crate::auth::principal_context::` 与顶层 re-export 链零改动。）
pub use pks_auth::principal_context::*;
