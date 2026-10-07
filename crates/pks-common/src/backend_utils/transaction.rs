//! PKS-DB 事务模块
//!
//! 事务状态和操作：
//! - TransactionStatus：活动/已提交/已回滚
//! - Transaction：事务上下文（含时间戳，支持 Snapshot Isolation）
//!
//! （Plan34 S3-b：类型已下沉 pks-common::transaction，原位 re-export 保持
//! `crate::storage::pks_backend::{Transaction, TransactionStatus}` 零改动。）

pub use crate::transaction::{IsolationLevel, Transaction, TransactionStatus};
