//! protocol::response_batch 批量/交互式事务类型覆盖测试
//!
//! 覆盖 `src/protocol/response_batch.rs` 全部 pub API：
//!   - `DsqpBatchTransaction` 结构体（operations / isolation_level / timeout_ms）
//!   - `DsqpInteractiveTransaction` 结构体（transaction_id / operation / isolation_level / batch）
//!
//! 覆盖维度：
//!   1. DsqpBatchTransaction 字段构造与访问（含 Option 字段）
//!   2. DsqpInteractiveTransaction 字段构造与访问
//!   3. 空 operations/batch 的有效性
//!   4. Clone 独立性（Vec<DsqpRequest> 深拷贝）
//!   5. Debug 格式

use pks_db::protocol::{
    DsqpBatchTransaction, DsqpInteractiveTransaction, DsqpOperation, DsqpRequest,
};

/// 构造最小 DsqpRequest fixture（仅 operation + table，其余默认）。
fn min_request(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        ..Default::default()
    }
}

// =============================================================================
// 一、DsqpBatchTransaction
// =============================================================================

/// 正常构造：operations 非空，isolation_level 和 timeout_ms 为 None。
#[test]
fn batch_transaction_constructs_with_operations_and_none_options() {
    let txn = DsqpBatchTransaction {
        operations: vec![
            min_request(DsqpOperation::Insert, "t1"),
            min_request(DsqpOperation::Update, "t2"),
        ],
        isolation_level: None,
        timeout_ms: None,
    };
    assert_eq!(txn.operations.len(), 2);
    assert_eq!(txn.operations[0].table, "t1");
    assert_eq!(txn.operations[0].operation, DsqpOperation::Insert);
    assert!(txn.isolation_level.is_none());
    assert!(txn.timeout_ms.is_none());
}

/// Option 字段可设置为 Some。
#[test]
fn batch_transaction_with_option_fields_set() {
    let txn = DsqpBatchTransaction {
        operations: vec![min_request(DsqpOperation::Select, "t")],
        isolation_level: Some("SERIALIZABLE".to_string()),
        timeout_ms: Some(5000),
    };
    assert_eq!(txn.isolation_level, Some("SERIALIZABLE".to_string()));
    assert_eq!(txn.timeout_ms, Some(5000));
}

/// 空 operations 应合法（交易可包含 0 个操作）。
#[test]
fn batch_transaction_empty_operations_is_valid() {
    let txn = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: None,
        timeout_ms: None,
    };
    assert!(txn.operations.is_empty());
}

// =============================================================================
// 二、DsqpInteractiveTransaction
// =============================================================================

/// 正常构造：含 transaction_id、operation、batch、isolation_level。
#[test]
fn interactive_transaction_constructs_with_all_fields() {
    let txn = DsqpInteractiveTransaction {
        transaction_id: "txn-abc".to_string(),
        operation: DsqpOperation::Upsert,
        isolation_level: None,
        batch: vec![min_request(DsqpOperation::Delete, "users")],
    };
    assert_eq!(txn.transaction_id, "txn-abc");
    assert_eq!(txn.operation, DsqpOperation::Upsert);
    assert_eq!(txn.batch.len(), 1);
    assert_eq!(txn.batch[0].table, "users");
}

/// batch 可为空 Vec。
#[test]
fn interactive_transaction_empty_batch_is_valid() {
    let txn = DsqpInteractiveTransaction {
        transaction_id: "empty".to_string(),
        operation: DsqpOperation::Select,
        isolation_level: Some("READ_COMMITTED".to_string()),
        batch: vec![],
    };
    assert!(txn.batch.is_empty());
}

// =============================================================================
// 三、Clone 独立性
// =============================================================================

/// Clone DsqpBatchTransaction 后修改 operations 不影响原始。
#[test]
fn batch_transaction_clone_operations_independence() {
    let original = DsqpBatchTransaction {
        operations: vec![min_request(DsqpOperation::Insert, "t")],
        isolation_level: None,
        timeout_ms: None,
    };
    let mut cloned = original.clone();
    cloned
        .operations
        .push(min_request(DsqpOperation::Delete, "t2"));
    assert_eq!(original.operations.len(), 1);
    assert_eq!(cloned.operations.len(), 2);
}

/// Clone DsqpInteractiveTransaction 后修改 batch 不影响原始。
#[test]
fn interactive_transaction_clone_batch_independence() {
    let original = DsqpInteractiveTransaction {
        transaction_id: "indep".to_string(),
        operation: DsqpOperation::Update,
        isolation_level: None,
        batch: vec![min_request(DsqpOperation::Insert, "t")],
    };
    let mut cloned = original.clone();
    cloned.batch.clear();
    assert_eq!(original.batch.len(), 1);
    assert!(cloned.batch.is_empty());
}

// =============================================================================
// 四、Debug 格式
// =============================================================================

/// Debug 应包含 operations 信息（不崩溃）。
#[test]
fn batch_transaction_debug_contains_operations() {
    let txn = DsqpBatchTransaction {
        operations: vec![min_request(DsqpOperation::Insert, "debug_table")],
        isolation_level: Some("SNAPSHOT".to_string()),
        timeout_ms: Some(100),
    };
    let s = format!("{:?}", txn);
    assert!(s.contains("debug_table"), "Debug 应包含 table 名");
    assert!(s.contains("SNAPSHOT"), "Debug 应包含 isolation_level");
}

/// Debug 应包含 transaction_id 和 operation。
#[test]
fn interactive_transaction_debug_contains_txn_id() {
    let txn = DsqpInteractiveTransaction {
        transaction_id: "dbg-99".to_string(),
        operation: DsqpOperation::Aggregate,
        isolation_level: None,
        batch: vec![],
    };
    let s = format!("{:?}", txn);
    assert!(s.contains("dbg-99"), "Debug 应包含 transaction_id");
    assert!(matches!(txn.operation, DsqpOperation::Aggregate));
}
