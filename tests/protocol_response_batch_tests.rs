//! protocol/response_batch.rs 覆盖率驱动测试
//!
//! 源文件是纯数据结构（DsqpBatchTransaction + DsqpInteractiveTransaction），
//! 无业务逻辑分支；覆盖率由 serde derive 生成的序列化/反序列化代码驱动。
//! 重点验证：
//! - `#[serde(rename = "transaction")]` 字段重命名
//! - `#[serde(default)]` 可选字段缺省行为
//! - 必填字段缺失时的错误路径
//! - Debug/Clone derive 行为
//! - DsqpOperation 在 InteractiveTransaction 中的变体保持
//!
//! 注意：DsqpRequest 未 derive PartialEq，故对包含 Vec<DsqpRequest> 的结构
//! 采用字段级断言而非整体相等比较。

use pks_db::protocol::{
    DsqpBatchTransaction, DsqpInteractiveTransaction, DsqpOperation, DsqpRequest,
};
use serde_json::{Value, json};

// ============================================================================
// DsqpBatchTransaction: serde rename="transaction" 行为
// ============================================================================

/// 验证 `operations` 字段序列化时被重命名为 "transaction" 键。
/// 这是 DSQP v1.5 协议对外契约，客户端必须以 "transaction" 提交。
#[test]
fn batch_transaction_serializes_operations_as_transaction_key() {
    // Arrange — 构造包含两个操作的批量事务
    let batch = DsqpBatchTransaction {
        operations: vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                ..Default::default()
            },
        ],
        isolation_level: None,
        timeout_ms: None,
    };

    // Act — 序列化为 JSON
    let json_str = serde_json::to_string(&batch).expect("序列化失败");
    let value: Value = serde_json::from_str(&json_str).expect("JSON 解析失败");

    // Assert — 键名为 "transaction"，且不存在原始 "operations" 键
    assert!(
        value.get("transaction").is_some(),
        "序列化结果应包含 \"transaction\" 键，实际: {}",
        json_str
    );
    assert!(
        value.get("operations").is_none(),
        "序列化结果不应包含 \"operations\" 键，实际: {}",
        json_str
    );
    assert_eq!(
        value["transaction"].as_array().map(|a| a.len()),
        Some(2),
        "transaction 数组应有 2 个元素"
    );
}

/// 验证从 JSON 的 "transaction" 键能正确反序列化到 `operations` 字段。
#[test]
fn batch_transaction_deserializes_from_transaction_key() {
    // Arrange — 使用 "transaction" 键构造协议 JSON
    let json_str = json!({
        "transaction": [
            {"operation": "insert", "table": "t1"},
            {"operation": "delete", "table": "t2"}
        ]
    });

    // Act — 反序列化
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert — operations 字段正确接收数组
    assert_eq!(batch.operations.len(), 2, "应解析出 2 个操作");
    assert_eq!(
        batch.operations[0].operation,
        DsqpOperation::Insert,
        "第一个操作应为 Insert"
    );
    assert_eq!(
        batch.operations[1].table, "t2",
        "第二个操作的 table 应为 t2"
    );
}

// ============================================================================
// DsqpBatchTransaction: #[serde(default)] 可选字段
// ============================================================================

/// 验证 JSON 缺省 isolation_level / timeout_ms 时，反序列化得到 None。
/// 这是 `#[serde(default)]` 对 Option<T> 的默认行为契约。
#[test]
fn batch_transaction_optional_fields_default_to_none_when_omitted() {
    // Arrange — JSON 仅包含必填的 transaction 字段
    let json_str = json!({
        "transaction": [{"operation": "select", "table": "t"}]
    });

    // Act
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert — 可选字段回退为 None
    assert!(
        batch.isolation_level.is_none(),
        "缺省 isolation_level 应为 None"
    );
    assert!(batch.timeout_ms.is_none(), "缺省 timeout_ms 应为 None");
}

/// 验证显式提供的 isolation_level 和 timeout_ms 能被保留。
#[test]
fn batch_transaction_preserves_isolation_and_timeout_values() {
    // Arrange
    let json_str = json!({
        "transaction": [{"operation": "select", "table": "t"}],
        "isolation_level": "serializable",
        "timeout_ms": 5000
    });

    // Act
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert — 精确值断言
    assert_eq!(
        batch.isolation_level.as_deref(),
        Some("serializable"),
        "isolation_level 应保留"
    );
    assert_eq!(batch.timeout_ms, Some(5000), "timeout_ms 应保留为 5000");
}

// ============================================================================
// DsqpBatchTransaction: 必填字段缺失错误路径
// ============================================================================

/// 验证 JSON 缺少 "transaction" 键时反序列化失败。
/// `operations` 没有 `#[serde(default)]`，故为必填字段。
#[test]
fn batch_transaction_rejects_missing_transaction_key() {
    // Arrange — 故意省略 transaction 键
    let json_str = json!({
        "isolation_level": "read_committed"
    });

    // Act
    let result: Result<DsqpBatchTransaction, _> = serde_json::from_value(json_str);

    // Assert — 必填字段缺失应报错，不能静默回退到空 vec
    assert!(
        result.is_err(),
        "缺少必填 \"transaction\" 字段应反序列化失败"
    );
    let err_msg = format!("{}", result.unwrap_err());
    assert!(
        err_msg.to_lowercase().contains("transaction")
            || err_msg.to_lowercase().contains("missing"),
        "错误信息应提及缺失的字段，实际: {}",
        err_msg
    );
}

// ============================================================================
// DsqpBatchTransaction: 边界值与构造
// ============================================================================

/// 验证空 operations 数组的边界场景。
/// 协议允许批量事务含 0 个操作（例如 begin/commit 占位）。
#[test]
fn batch_transaction_handles_empty_operations_vec() {
    // Arrange
    let json_str = json!({
        "transaction": []
    });

    // Act
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert
    assert!(
        batch.operations.is_empty(),
        "空 transaction 数组应得到空 operations"
    );
}

/// 验证直接结构体构造保留所有字段值（不经过 serde）。
/// 覆盖 DsqpBatchTransaction 的字段访问器与 Debug/Clone derive。
#[test]
fn batch_transaction_construction_preserves_field_values() {
    // Arrange
    let batch = DsqpBatchTransaction {
        operations: vec![DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "saga_table".into(),
            ..Default::default()
        }],
        isolation_level: Some("snapshot".into()),
        timeout_ms: Some(1234),
    };

    // Act — Clone derive
    let cloned = batch.clone();

    // Assert — Debug 输出包含结构体名，Clone 后字段一致
    let debug_str = format!("{:?}", batch);
    assert!(
        debug_str.contains("DsqpBatchTransaction"),
        "Debug 输出应包含结构体名，实际: {}",
        debug_str
    );
    assert_eq!(cloned.operations.len(), 1);
    assert_eq!(cloned.operations[0].operation, DsqpOperation::Saga);
    assert_eq!(cloned.isolation_level.as_deref(), Some("snapshot"));
    assert_eq!(cloned.timeout_ms, Some(1234));
}

/// 验证完整 serde roundtrip：序列化→反序列化字段级一致。
/// 覆盖 Serialize + Deserialize 两条 derive 代码路径。
#[test]
fn batch_transaction_roundtrips_all_fields_through_serde_json() {
    // Arrange
    let original = DsqpBatchTransaction {
        operations: vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "roundtrip_t".into(),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Commit,
                table: "roundtrip_t".into(),
                ..Default::default()
            },
        ],
        isolation_level: Some("repeatable_read".into()),
        timeout_ms: Some(9999),
    };

    // Act — roundtrip
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: DsqpBatchTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — DsqpRequest 无 PartialEq，按字段断言
    assert_eq!(
        restored.operations.len(),
        original.operations.len(),
        "roundtrip 后 operations 数量应一致"
    );
    assert_eq!(
        restored.operations[0].operation, original.operations[0].operation,
        "roundtrip 后第一个操作变体应一致"
    );
    assert_eq!(
        restored.operations[1].operation, original.operations[1].operation,
        "roundtrip 后第二个操作变体应一致"
    );
    assert_eq!(
        restored.isolation_level, original.isolation_level,
        "roundtrip 后 isolation_level 应一致"
    );
    assert_eq!(
        restored.timeout_ms, original.timeout_ms,
        "roundtrip 后 timeout_ms 应一致"
    );
}

// ============================================================================
// DsqpInteractiveTransaction: 基础 serde 行为
// ============================================================================

/// 验证 InteractiveTransaction 完整 serde roundtrip 字段一致。
/// 这是 DSQP v1.5 交互式事务的核心契约。
#[test]
fn interactive_transaction_roundtrips_all_fields_through_serde_json() {
    // Arrange — 所有字段填充
    let original = DsqpInteractiveTransaction {
        transaction_id: "txn-2026-abc".into(),
        operation: DsqpOperation::Begin,
        isolation_level: Some("serializable".into()),
        batch: vec![DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "rt".into(),
            ..Default::default()
        }],
    };

    // Act — roundtrip
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: DsqpInteractiveTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — 字段级精确断言
    assert_eq!(restored.transaction_id, original.transaction_id);
    assert_eq!(restored.operation, original.operation);
    assert_eq!(restored.isolation_level, original.isolation_level);
    assert_eq!(
        restored.batch.len(),
        original.batch.len(),
        "roundtrip 后 batch 数量应一致"
    );
    assert_eq!(
        restored.batch[0].operation, original.batch[0].operation,
        "roundtrip 后 batch 内操作变体应一致"
    );
}

/// 验证 isolation_level 与 batch 在 JSON 中缺省时回退到 None / 空 vec。
/// 这是 `#[serde(default)]` 对 InteractiveTransaction 两个可选字段的契约。
#[test]
fn interactive_transaction_optional_fields_default_when_omitted() {
    // Arrange — JSON 仅含必填字段
    let json_str = json!({
        "transaction_id": "txn-min",
        "operation": "select"
    });

    // Act
    let itxn: DsqpInteractiveTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert — 可选字段默认值
    assert!(
        itxn.isolation_level.is_none(),
        "缺省 isolation_level 应为 None"
    );
    assert!(itxn.batch.is_empty(), "缺省 batch 应为空 vec");
}

// ============================================================================
// DsqpInteractiveTransaction: 必填字段缺失错误路径
// ============================================================================

/// 验证缺失 transaction_id 时反序列化失败。
/// `transaction_id: String` 无 `#[serde(default)]`，为必填。
#[test]
fn interactive_transaction_rejects_missing_transaction_id() {
    // Arrange — 故意省略 transaction_id
    let json_str = json!({
        "operation": "select"
    });

    // Act
    let result: Result<DsqpInteractiveTransaction, _> = serde_json::from_value(json_str);

    // Assert
    assert!(result.is_err(), "缺少必填 transaction_id 应反序列化失败");
}

/// 验证缺失 operation 时反序列化失败。
/// `operation: DsqpOperation` 无 `#[serde(default)]`，为必填。
#[test]
fn interactive_transaction_rejects_missing_operation() {
    // Arrange — 故意省略 operation
    let json_str = json!({
        "transaction_id": "txn-x"
    });

    // Act
    let result: Result<DsqpInteractiveTransaction, _> = serde_json::from_value(json_str);

    // Assert
    assert!(result.is_err(), "缺少必填 operation 应反序列化失败");
}

/// 验证 operation 字段使用非法枚举值时反序列化失败。
/// 覆盖 DsqpOperation 反序列化的未知变体错误分支。
#[test]
fn interactive_transaction_rejects_invalid_operation_variant() {
    // Arrange — 非法 operation 值
    let json_str = json!({
        "transaction_id": "txn-bad",
        "operation": "not_a_real_operation"
    });

    // Act
    let result: Result<DsqpInteractiveTransaction, _> = serde_json::from_value(json_str);

    // Assert
    assert!(result.is_err(), "非法 operation 变体应反序列化失败");
}

// ============================================================================
// DsqpInteractiveTransaction: 构造、边界、derive 行为
// ============================================================================

/// 验证直接构造保留所有字段值（不经过 serde）。
/// 覆盖 InteractiveTransaction 字段访问器与 Debug derive。
#[test]
fn interactive_transaction_construction_preserves_field_values() {
    // Arrange
    let itxn = DsqpInteractiveTransaction {
        transaction_id: "txn-construct".into(),
        operation: DsqpOperation::Rollback,
        isolation_level: Some("read_committed".into()),
        batch: vec![],
    };

    // Act — Debug 输出
    let debug_str = format!("{:?}", itxn);

    // Assert — Debug 输出包含结构体名与字段值
    assert!(
        debug_str.contains("DsqpInteractiveTransaction"),
        "Debug 输出应包含结构体名，实际: {}",
        debug_str
    );
    assert!(
        debug_str.contains("txn-construct"),
        "Debug 输出应包含 transaction_id 值"
    );
    assert_eq!(itxn.transaction_id, "txn-construct");
    assert_eq!(itxn.operation, DsqpOperation::Rollback);
}

/// 验证 Clone derive 创建字段一致的副本。
#[test]
fn interactive_transaction_clone_preserves_all_fields() {
    // Arrange
    let original = DsqpInteractiveTransaction {
        transaction_id: "txn-clone".into(),
        operation: DsqpOperation::Commit,
        isolation_level: Some("snapshot".into()),
        batch: vec![DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "clone_t".into(),
            ..Default::default()
        }],
    };

    // Act
    let cloned = original.clone();

    // Assert — Clone 后字段逐项一致
    assert_eq!(cloned.transaction_id, original.transaction_id);
    assert_eq!(cloned.operation, original.operation);
    assert_eq!(cloned.isolation_level, original.isolation_level);
    assert_eq!(cloned.batch.len(), original.batch.len());
    assert_eq!(cloned.batch[0].operation, original.batch[0].operation);
}

/// 验证 operation 字段能携带各种 DsqpOperation 变体经过 serde roundtrip。
/// 覆盖 operation 字段在多种枚举变体下的序列化稳定性。
#[test]
fn interactive_transaction_preserves_multiple_operation_variants_through_roundtrip() {
    // Arrange — 选取若干代表性变体（含 snake_case 与 rename 变体）
    let variants = [
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
        DsqpOperation::Saga,
        DsqpOperation::Pipeline,
        DsqpOperation::VectorSearch, // 有 rename="vectorsearch"
    ];

    for variant in variants {
        let itxn = DsqpInteractiveTransaction {
            transaction_id: "txn-variant".into(),
            operation: variant.clone(),
            isolation_level: None,
            batch: Vec::new(),
        };

        // Act — roundtrip
        let json = serde_json::to_string(&itxn).expect("序列化失败");
        let restored: DsqpInteractiveTransaction =
            serde_json::from_str(&json).expect("反序列化失败");

        // Assert — 每个变体都应 roundtrip 一致
        assert_eq!(
            restored.operation, variant,
            "变体 {:?} roundtrip 失败，JSON: {}",
            variant, json
        );
    }
}

/// 验证 batch 字段在含多请求时的 roundtrip 一致性。
#[test]
fn interactive_transaction_batch_roundtrips_with_multiple_requests() {
    // Arrange
    let original = DsqpInteractiveTransaction {
        transaction_id: "txn-multi".into(),
        operation: DsqpOperation::Begin,
        isolation_level: None,
        batch: vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t_a".into(),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: "t_b".into(),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "t_c".into(),
                ..Default::default()
            },
        ],
    };

    // Act — roundtrip
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: DsqpInteractiveTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — batch 数量与每项操作变体一致
    assert_eq!(restored.batch.len(), 3);
    assert_eq!(restored.batch[0].operation, DsqpOperation::Insert);
    assert_eq!(restored.batch[1].operation, DsqpOperation::Update);
    assert_eq!(restored.batch[2].operation, DsqpOperation::Delete);
    assert_eq!(restored.batch[2].table, "t_c");
}
