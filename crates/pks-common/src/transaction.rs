//! 事务上下文类型（Plan34 S3-b：自 src/storage/pks_backend/transaction.rs 下沉）
//!
//! 纯数据契约；原位 re-export 保持
//! `crate::storage::pks_backend::{Transaction, TransactionStatus}` 零改动
//! （StorageBackend trait 签名 begin() 消费它）。

use std::collections::HashMap;

/// 事务状态
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

/// 事务上下文
///
/// W7（方案 C 简化 MVCC）：增加 begin_ts / commit_ts 时间戳，
/// 不做版本链，仅做提交时序判断，支撑 Snapshot Isolation 语义。
#[derive(Debug, Clone)]
pub struct Transaction {
    pub txn_id: String,
    pub status: TransactionStatus,
    pub snapshot: HashMap<String, Vec<u8>>,
    /// 事务开始时间戳（begin 时分配）
    pub begin_ts: u64,
    /// 事务提交时间戳（commit 时分配），None 表示未提交
    pub commit_ts: Option<u64>,
}
