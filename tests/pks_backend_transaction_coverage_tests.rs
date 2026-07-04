/// pks_backend/transaction.rs 覆盖测试
///
/// 铁律 17: AAA 模式 + 精确断言
/// 覆盖 TransactionStatus 枚举 + Transaction 结构体 全分支
use pks_db::storage::pks_backend::transaction::{Transaction, TransactionStatus};
use std::collections::HashMap;

// ============================================================================
// TransactionStatus — 枚举变体
// ============================================================================

/// Active 变体
#[test]
fn transaction_status_active() {
    let status = TransactionStatus::Active;
    assert_eq!(status, TransactionStatus::Active);
    assert_ne!(status, TransactionStatus::Committed);
    assert_ne!(status, TransactionStatus::RolledBack);
}

/// Committed 变体
#[test]
fn transaction_status_committed() {
    let status = TransactionStatus::Committed;
    assert_eq!(status, TransactionStatus::Committed);
    assert_ne!(status, TransactionStatus::Active);
    assert_ne!(status, TransactionStatus::RolledBack);
}

/// RolledBack 变体
#[test]
fn transaction_status_rolled_back() {
    let status = TransactionStatus::RolledBack;
    assert_eq!(status, TransactionStatus::RolledBack);
    assert_ne!(status, TransactionStatus::Active);
    assert_ne!(status, TransactionStatus::Committed);
}

/// Clone 保持值一致
#[test]
fn transaction_status_clone_preserves_value() {
    let original = TransactionStatus::Active;
    let cloned = original.clone();
    assert_eq!(original, cloned);
}

/// Debug 输出包含变体名
#[test]
fn transaction_status_debug_contains_variant_name() {
    assert!(format!("{:?}", TransactionStatus::Active).contains("Active"));
    assert!(format!("{:?}", TransactionStatus::Committed).contains("Committed"));
    assert!(format!("{:?}", TransactionStatus::RolledBack).contains("RolledBack"));
}

// ============================================================================
// Transaction — 结构体
// ============================================================================

/// 构造 Transaction
#[test]
fn transaction_construction() {
    let txn = Transaction {
        txn_id: "txn-001".into(),
        status: TransactionStatus::Active,
        snapshot: HashMap::new(),
        begin_ts: 0,
        commit_ts: None,
    };
    assert_eq!(txn.txn_id, "txn-001");
    assert_eq!(txn.status, TransactionStatus::Active);
    assert!(txn.snapshot.is_empty());
}

/// Clone 保持字段值独立
#[test]
fn transaction_clone_preserves_fields() {
    let mut snap = HashMap::new();
    snap.insert("table1".into(), vec![1, 2, 3]);
    let original = Transaction {
        txn_id: "txn-002".into(),
        status: TransactionStatus::Committed,
        snapshot: snap.clone(),
        begin_ts: 0,
        commit_ts: None,
    };
    let cloned = original.clone();
    assert_eq!(cloned.txn_id, original.txn_id);
    assert_eq!(cloned.status, original.status);
    assert_eq!(cloned.snapshot, original.snapshot);
}

/// Debug 输出包含字段信息
#[test]
fn transaction_debug_contains_fields() {
    let txn = Transaction {
        txn_id: "dbg-1".into(),
        status: TransactionStatus::RolledBack,
        snapshot: HashMap::new(),
        begin_ts: 0,
        commit_ts: None,
    };
    let debug_str = format!("{:?}", txn);
    assert!(debug_str.contains("dbg-1"));
    assert!(debug_str.contains("RolledBack"));
}

/// 带快照的 Transaction 状态转换
#[test]
fn transaction_with_snapshot_state_transition() {
    let mut txn = Transaction {
        txn_id: "txn-003".into(),
        status: TransactionStatus::Active,
        snapshot: HashMap::new(),
        begin_ts: 0,
        commit_ts: None,
    };
    txn.snapshot.insert("t1".into(), b"data".to_vec());
    txn.status = TransactionStatus::Committed;
    assert_eq!(txn.status, TransactionStatus::Committed);
    assert_eq!(txn.snapshot.len(), 1);
}
