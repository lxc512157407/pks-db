/// PKS-DB 事务模块
///
/// 事务状态和操作：
/// - TransactionStatus：活动/已提交/已回滚
/// - Transaction：事务上下文
use std::collections::HashMap;

/// 事务状态
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

/// 事务上下文
#[derive(Debug, Clone)]
pub struct Transaction {
    pub txn_id: String,
    pub status: TransactionStatus,
    pub snapshot: HashMap<String, Vec<u8>>,
}
