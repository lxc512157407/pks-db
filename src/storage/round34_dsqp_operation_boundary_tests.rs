//! Round 34 DsqpOperation 深度边界值测试
//!
//! 覆盖：操作枚举边界、序列化、反序列化、转换
//! 覆盖：所有操作变体、大小写处理、无效操作
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::protocol::DsqpOperation;
use std::sync::Arc;
use std::str::FromStr;

// ==================== 操作枚举变体测试 ====================

#[test]
fn test_all_operation_variants() {
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
    ];

    // 所有变体应该能正常创建
    for op in operations {
        let _ = format!("{:?}", op);
    }
}

#[test]
fn test_operation_clone() {
    let op = DsqpOperation::Insert;
    let cloned = op.clone();
    assert!(
        matches!(cloned, DsqpOperation::Insert),
        "Cloned operation should match"
    );
}

#[test]
fn test_operation_debug() {
    let op = DsqpOperation::Select;
    let debug_str = format!("{:?}", op);
    assert!(!debug_str.is_empty(), "Debug string should not be empty");
}

#[test]
fn test_operation_partial_eq() {
    let op1 = DsqpOperation::Insert;
    let op2 = DsqpOperation::Insert;
    let op3 = DsqpOperation::Delete;

    assert_eq!(op1, op2, "Same operations should be equal");
    assert_ne!(op1, op3, "Different operations should not be equal");
}

// ==================== FromStr 测试 ====================

#[test]
fn test_from_str_select() {
    let op = DsqpOperation::from_str("select");
    assert!(op.is_ok(), "Should parse 'select'");
    assert!(matches!(op.unwrap(), DsqpOperation::Select));
}

#[test]
fn test_from_str_insert() {
    let op = DsqpOperation::from_str("insert");
    assert!(op.is_ok(), "Should parse 'insert'");
    assert!(matches!(op.unwrap(), DsqpOperation::Insert));
}

#[test]
fn test_from_str_update() {
    let op = DsqpOperation::from_str("update");
    assert!(op.is_ok(), "Should parse 'update'");
    assert!(matches!(op.unwrap(), DsqpOperation::Update));
}

#[test]
fn test_from_str_delete() {
    let op = DsqpOperation::from_str("delete");
    assert!(op.is_ok(), "Should parse 'delete'");
    assert!(matches!(op.unwrap(), DsqpOperation::Delete));
}

#[test]
fn test_from_str_upsert() {
    let op = DsqpOperation::from_str("upsert");
    assert!(op.is_ok(), "Should parse 'upsert'");
    assert!(matches!(op.unwrap(), DsqpOperation::Upsert));
}

#[test]
fn test_from_str_invalid() {
    let op = DsqpOperation::from_str("invalid");
    assert!(op.is_err(), "Should fail to parse 'invalid'");
}

#[test]
fn test_from_str_empty() {
    let op = DsqpOperation::from_str("");
    assert!(op.is_err(), "Should fail to parse empty string");
}

#[test]
fn test_from_str_case_insensitive() {
    // DSQP 操作应该是大小写不敏感的
    let op_lower = DsqpOperation::from_str("select");
    let op_upper = DsqpOperation::from_str("SELECT");
    let op_mixed = DsqpOperation::from_str("Select");

    assert!(op_lower.is_ok(), "lowercase should work");
    assert!(op_upper.is_ok(), "UPPERCASE should work");
    assert!(op_mixed.is_ok(), "MixedCase should work");
}

// ==================== 序列化/反序列化测试 ====================

#[test]
fn test_operation_serialize() {
    let op = DsqpOperation::Insert;
    let serialized = serde_json::to_string(&op);
    assert!(serialized.is_ok(), "Operation should serialize");
}

#[test]
fn test_operation_deserialize() {
    // DsqpOperation uses snake_case for serialization
    let json = r#""select""#;
    let deserialized: Result<DsqpOperation, _> = serde_json::from_str(json);
    assert!(deserialized.is_ok(), "Operation should deserialize");
    assert!(matches!(deserialized.unwrap(), DsqpOperation::Select));
}

#[test]
fn test_operation_roundtrip() {
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
    ];

    for op in operations {
        let serialized = serde_json::to_string(&op).unwrap();
        let deserialized: DsqpOperation = serde_json::from_str(&serialized).unwrap();
        assert_eq!(op, deserialized, "Roundtrip should preserve operation");
    }
}

#[test]
fn test_operation_deserialize_invalid() {
    let json = r#""invalid_operation""#;
    let deserialized: Result<DsqpOperation, _> = serde_json::from_str(json);
    assert!(
        deserialized.is_err(),
        "Invalid operation should fail to deserialize"
    );
}

// ==================== Display 测试 ====================

#[test]
fn test_operation_display() {
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
    ];

    for op in operations {
        let display = format!("{}", op);
        assert!(!display.is_empty(), "Display should not be empty");
    }
}

// ==================== 边界值测试 ====================

#[test]
fn test_operation_eq() {
    let op1 = DsqpOperation::Insert;
    let op2 = DsqpOperation::Insert;
    let op3 = DsqpOperation::Delete;

    assert_eq!(op1, op2, "Same operations should be equal");
    assert_ne!(op1, op3, "Different operations should not be equal");
}

#[test]
fn test_operation_match() {
    let op = DsqpOperation::Update;

    let result = match op {
        DsqpOperation::Select => "select",
        DsqpOperation::Insert => "insert",
        DsqpOperation::Update => "update",
        DsqpOperation::Delete => "delete",
        DsqpOperation::Upsert => "upsert",
        _ => "other",
    };

    assert_eq!(result, "update", "Match should return correct string");
}

#[test]
fn test_operation_from_str_all_variants() {
    let variants = vec![
        ("select", DsqpOperation::Select),
        ("insert", DsqpOperation::Insert),
        ("update", DsqpOperation::Update),
        ("delete", DsqpOperation::Delete),
        ("upsert", DsqpOperation::Upsert),
    ];

    for (s, expected) in variants {
        let parsed = DsqpOperation::from_str(s);
        assert!(parsed.is_ok(), "Should parse '{}'", s);
        assert_eq!(parsed.unwrap(), expected, "Parsed should match expected");
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_operation_from_str_performance() {
    let variants = vec!["select", "insert", "update", "delete", "upsert"];

    let start = std::time::Instant::now();
    for _ in 0..10000 {
        for s in &variants {
            let _ = DsqpOperation::from_str(s);
        }
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "50000 from_str should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_operation_serialize_performance() {
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
    ];

    let start = std::time::Instant::now();
    for _ in 0..10000 {
        for op in &operations {
            let _ = serde_json::to_string(op);
        }
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "50000 serializations should be fast, took {:?}",
        duration
    );
}
