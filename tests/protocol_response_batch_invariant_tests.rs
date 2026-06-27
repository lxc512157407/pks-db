//! protocol/response_batch.rs Proptest 不变量测试
//!
//! 不变量：
//! - DsqpBatchTransaction roundtrip：序列化→反序列化字段级一致
//! - DsqpBatchTransaction operations 计数稳定
//! - DsqpBatchTransaction isolation_level 值稳定
//! - DsqpBatchTransaction timeout_ms 值稳定
//! - DsqpBatchTransaction 序列化输出始终使用 "transaction" 键（而非 "operations"）
//! - DsqpInteractiveTransaction roundtrip：transaction_id + operation 一致
//! - DsqpInteractiveTransaction isolation_level 值稳定
//! - DsqpInteractiveTransaction batch 计数稳定

use pks_db::protocol::{
    DsqpBatchTransaction, DsqpInteractiveTransaction, DsqpOperation, DsqpRequest,
};
use proptest::prelude::*;
use serde_json::Value;

// ============================================================================
// 不变量 1: DsqpBatchTransaction operations 计数 roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 operations 数量下，序列化→反序列化计数应保持一致。
    /// 这是 DSQP 批量事务最关键的不变量：客户端提交 N 个操作，服务端必须收到 N 个。
    #[test]
    fn prop_batch_transaction_operations_count_roundtrip(n in 0usize..20) {
        // Arrange — 构造 n 个操作的批量事务
        let original = DsqpBatchTransaction {
            operations: (0..n).map(|i| DsqpRequest {
                operation: DsqpOperation::Insert,
                table: format!("t_{i}"),
                ..Default::default()
            }).collect(),
            isolation_level: None,
            timeout_ms: None,
        };

        // Act — roundtrip
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpBatchTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert — 计数不变
        prop_assert_eq!(
            restored.operations.len(),
            original.operations.len(),
            "roundtrip 后 operations 计数应保持 = {}", n
        );
    }
}

// ============================================================================
// 不变量 2: DsqpBatchTransaction isolation_level 值 roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 isolation_level 字符串，roundtrip 后值不变。
    #[test]
    fn prop_batch_transaction_isolation_level_roundtrip(
        level in "(serializable|repeatable_read|read_committed|snapshot|none)"
    ) {
        // Arrange
        let original = DsqpBatchTransaction {
            operations: vec![DsqpRequest {
                operation: DsqpOperation::Select,
                table: "iso_t".into(),
                ..Default::default()
            }],
            isolation_level: Some(level.clone()),
            timeout_ms: None,
        };

        // Act — roundtrip
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpBatchTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert — 值不变
        prop_assert_eq!(
            restored.isolation_level.as_deref(),
            Some(level.as_str()),
            "isolation_level roundtrip 后应保持原值"
        );
    }
}

// ============================================================================
// 不变量 3: DsqpBatchTransaction timeout_ms 值 roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 timeout_ms 值，roundtrip 后值不变。
    #[test]
    fn prop_batch_transaction_timeout_ms_roundtrip(t in 0u64..=60_000) {
        // Arrange
        let original = DsqpBatchTransaction {
            operations: Vec::new(),
            isolation_level: None,
            timeout_ms: Some(t),
        };

        // Act — roundtrip
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpBatchTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert — 值不变
        prop_assert_eq!(
            restored.timeout_ms,
            Some(t),
            "timeout_ms roundtrip 后应保持原值"
        );
    }
}

// ============================================================================
// 不变量 4: DsqpBatchTransaction 序列化键名恒为 "transaction"
// ============================================================================

proptest! {
    /// 不论 operations 内容，序列化输出必须使用 "transaction" 键而非 "operations"。
    /// 这是协议契约，客户端依赖此键名解析。
    #[test]
    fn prop_batch_transaction_always_serializes_as_transaction_key(
        n in 1usize..5
    ) {
        // Arrange
        let batch = DsqpBatchTransaction {
            operations: (0..n).map(|_| DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "k_t".into(),
                ..Default::default()
            }).collect(),
            isolation_level: None,
            timeout_ms: None,
        };

        // Act — 序列化
        let json = serde_json::to_string(&batch).expect("序列化失败");
        let value: Value = serde_json::from_str(&json).expect("JSON 解析失败");

        // Assert — "transaction" 键存在，"operations" 键不存在
        prop_assert!(
            value.get("transaction").is_some(),
            "序列化输出必须包含 \"transaction\" 键: {}", json
        );
        prop_assert!(
            value.get("operations").is_none(),
            "序列化输出不应包含 \"operations\" 键: {}", json
        );
    }
}

// ============================================================================
// 不变量 5: DsqpInteractiveTransaction transaction_id roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 transaction_id 字符串，roundtrip 后值不变；operation 变体保持。
    #[test]
    fn prop_interactive_transaction_id_and_operation_roundtrip(
        id in "txn-[a-z0-9]{1,15}",
        op_idx in 0usize..6
    ) {
        // Arrange — 用索引选取代表性 operation 变体
        let candidates = [
            DsqpOperation::Begin,
            DsqpOperation::Commit,
            DsqpOperation::Rollback,
            DsqpOperation::Saga,
            DsqpOperation::Pipeline,
            DsqpOperation::Call,
        ];
        let chosen = candidates[op_idx % candidates.len()].clone();

        let original = DsqpInteractiveTransaction {
            transaction_id: id.clone(),
            operation: chosen.clone(),
            isolation_level: None,
            batch: Vec::new(),
        };

        // Act — roundtrip
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpInteractiveTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(restored.transaction_id, id);
        prop_assert_eq!(restored.operation, chosen);
    }
}

// ============================================================================
// 不变量 6: DsqpInteractiveTransaction isolation_level roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 isolation_level，roundtrip 后值不变。
    #[test]
    fn prop_interactive_transaction_isolation_level_roundtrip(
        level in "(serializable|snapshot|read_committed)"
    ) {
        // Arrange
        let original = DsqpInteractiveTransaction {
            transaction_id: "txn-iso".into(),
            operation: DsqpOperation::Begin,
            isolation_level: Some(level.clone()),
            batch: Vec::new(),
        };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpInteractiveTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(
            restored.isolation_level.as_deref(),
            Some(level.as_str())
        );
    }
}

// ============================================================================
// 不变量 7: DsqpInteractiveTransaction batch 计数 roundtrip 稳定
// ============================================================================

proptest! {
    /// 任意 batch 请求数量，roundtrip 后计数不变。
    #[test]
    fn prop_interactive_transaction_batch_count_roundtrip(n in 0usize..15) {
        // Arrange
        let original = DsqpInteractiveTransaction {
            transaction_id: "txn-batch".into(),
            operation: DsqpOperation::Begin,
            isolation_level: None,
            batch: (0..n).map(|i| DsqpRequest {
                operation: DsqpOperation::Insert,
                table: format!("b_{i}"),
                ..Default::default()
            }).collect(),
        };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpInteractiveTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(
            restored.batch.len(),
            original.batch.len(),
            "roundtrip 后 batch 计数应保持 = {}", n
        );
    }
}
