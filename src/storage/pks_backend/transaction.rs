/// PKS-DB 事务模块
///
/// 事务状态和操作：
/// - TransactionStatus：活动/已提交/已回滚
/// - Transaction：事务上下文（含时间戳，支持 Snapshot Isolation）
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
