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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_txn() -> Transaction {
        Transaction {
            txn_id: "txn-1".into(),
            status: TransactionStatus::Active,
            snapshot: HashMap::from([("k".to_string(), vec![1u8, 2, 3])]),
            begin_ts: 100,
            commit_ts: None,
        }
    }

    #[test]
    fn transaction_status_equality_semantics() {
        assert_eq!(TransactionStatus::Active, TransactionStatus::Active);
        assert_ne!(TransactionStatus::Active, TransactionStatus::Committed);
        assert_ne!(TransactionStatus::Committed, TransactionStatus::RolledBack);
        assert_ne!(TransactionStatus::RolledBack, TransactionStatus::Active);
    }

    #[test]
    fn transaction_status_is_cloneable() {
        let s = TransactionStatus::Committed;
        let c = s.clone();
        assert_eq!(s, c);
    }

    #[test]
    fn transaction_construction_defaults() {
        let txn = sample_txn();
        assert_eq!(txn.txn_id, "txn-1");
        assert_eq!(txn.status, TransactionStatus::Active);
        assert_eq!(txn.begin_ts, 100);
        assert!(txn.commit_ts.is_none(), "未提交事务 commit_ts 必须为 None");
        assert_eq!(txn.snapshot.get("k").map(|v| v.as_slice()), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn transaction_commit_ts_transition() {
        // Snapshot Isolation 契约：commit 时分配 commit_ts
        let mut txn = sample_txn();
        txn.status = TransactionStatus::Committed;
        txn.commit_ts = Some(200);
        assert!(txn.commit_ts.unwrap() > txn.begin_ts, "提交时间戳必须晚于开始时间戳");
    }

    #[test]
    fn transaction_clone_is_deep_on_snapshot() {
        let txn = sample_txn();
        let mut clone = txn.clone();
        clone.snapshot.insert("k2".into(), vec![9]);
        assert!(
            !txn.snapshot.contains_key("k2"),
            "clone 后修改副本 snapshot 不得影响原事务"
        );
    }
}
