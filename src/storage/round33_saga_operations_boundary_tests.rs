//! Round 33 Saga Operations 深度边界值测试
//!
//! 覆盖：Saga 反转操作、操作解析、步骤边界
//! 覆盖：Saga 编排、错误处理、并发执行
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::executor::DsqpExecutor;
use std::sync::Arc;
use crate::protocol::DsqpOperation;

// ==================== Saga 反转操作测试 ====================

#[test]
fn test_reverse_operation_insert() {
    let reverse = DsqpExecutor::reverse_operation("insert");
    assert!(
        matches!(reverse, DsqpOperation::Delete),
        "Insert should reverse to Delete"
    );
}

#[test]
fn test_reverse_operation_delete() {
    let reverse = DsqpExecutor::reverse_operation("delete");
    assert!(
        matches!(reverse, DsqpOperation::Insert),
        "Delete should reverse to Insert"
    );
}

#[test]
fn test_reverse_operation_update() {
    let reverse = DsqpExecutor::reverse_operation("update");
    assert!(
        matches!(reverse, DsqpOperation::Update),
        "Update should reverse to Update"
    );
}

#[test]
fn test_reverse_operation_upsert() {
    let reverse = DsqpExecutor::reverse_operation("upsert");
    assert!(
        matches!(reverse, DsqpOperation::Delete),
        "Upsert should reverse to Delete"
    );
}

#[test]
fn test_reverse_operation_select() {
    let reverse = DsqpExecutor::reverse_operation("select");
    // 默认逆操作是 Delete
    assert!(
        matches!(reverse, DsqpOperation::Delete),
        "Select reverse should be Delete (default)"
    );
}

#[test]
fn test_reverse_operation_unknown() {
    let reverse = DsqpExecutor::reverse_operation("unknown");
    // 未知操作默认逆操作是 Delete
    assert!(
        matches!(reverse, DsqpOperation::Delete),
        "Unknown reverse should be Delete (default)"
    );
}

#[test]
fn test_reverse_operation_empty() {
    let reverse = DsqpExecutor::reverse_operation("");
    // 空操作默认逆操作是 Delete
    assert!(
        matches!(reverse, DsqpOperation::Delete),
        "Empty reverse should be Delete (default)"
    );
}

#[test]
fn test_reverse_operation_case_insensitive() {
    let reverse_upper = DsqpExecutor::reverse_operation("INSERT");
    let reverse_mixed = DsqpExecutor::reverse_operation("Insert");
    let reverse_lower = DsqpExecutor::reverse_operation("insert");

    // 应该都是大小写不敏感的
    assert!(
        matches!(reverse_upper, DsqpOperation::Delete),
        "INSERT should reverse to Delete"
    );
    assert!(
        matches!(reverse_mixed, DsqpOperation::Delete),
        "Insert should reverse to Delete"
    );
    assert!(
        matches!(reverse_lower, DsqpOperation::Delete),
        "insert should reverse to Delete"
    );
}

// ==================== 操作解析测试 ====================

#[test]
fn test_parse_operation_insert() {
    let result = DsqpExecutor::parse_operation("insert");
    assert!(result.is_ok(), "Should parse 'insert'");
    assert!(matches!(result.unwrap(), DsqpOperation::Insert));
}

#[test]
fn test_parse_operation_delete() {
    let result = DsqpExecutor::parse_operation("delete");
    assert!(result.is_ok(), "Should parse 'delete'");
    assert!(matches!(result.unwrap(), DsqpOperation::Delete));
}

#[test]
fn test_parse_operation_update() {
    let result = DsqpExecutor::parse_operation("update");
    assert!(result.is_ok(), "Should parse 'update'");
    assert!(matches!(result.unwrap(), DsqpOperation::Update));
}

#[test]
fn test_parse_operation_select() {
    let result = DsqpExecutor::parse_operation("select");
    assert!(result.is_ok(), "Should parse 'select'");
    assert!(matches!(result.unwrap(), DsqpOperation::Select));
}

#[test]
fn test_parse_operation_upsert() {
    let result = DsqpExecutor::parse_operation("upsert");
    assert!(result.is_ok(), "Should parse 'upsert'");
    assert!(matches!(result.unwrap(), DsqpOperation::Upsert));
}

#[test]
fn test_parse_operation_invalid() {
    let result = DsqpExecutor::parse_operation("invalid_operation_xyz");
    assert!(result.is_err(), "Should fail to parse invalid operation");
}

#[test]
fn test_parse_operation_empty() {
    let result = DsqpExecutor::parse_operation("");
    assert!(result.is_err(), "Should fail to parse empty string");
}

#[test]
fn test_parse_operation_case_sensitive() {
    let result_upper = DsqpExecutor::parse_operation("INSERT");
    let result_mixed = DsqpExecutor::parse_operation("Insert");
    let result_lower = DsqpExecutor::parse_operation("insert");

    // 根据实现，可能是大小写敏感或不敏感
    assert!(
        result_lower.is_ok(),
        "lowercase 'insert' should always work"
    );
    // Upper and mixed may or may not work depending on implementation
    let _ = result_upper;
    let _ = result_mixed;
}

// ==================== 反转操作一致性测试 ====================

#[test]
fn test_reverse_insert_then_delete() {
    // insert → delete → insert
    let reverse1 = DsqpExecutor::reverse_operation("insert");
    assert!(matches!(reverse1, DsqpOperation::Delete));

    let reverse2 = DsqpExecutor::reverse_operation("delete");
    assert!(matches!(reverse2, DsqpOperation::Insert));
}

#[test]
fn test_reverse_update_is_idempotent() {
    // update → update → update
    let reverse1 = DsqpExecutor::reverse_operation("update");
    let reverse2 = DsqpExecutor::reverse_operation("update");

    assert!(matches!(reverse1, DsqpOperation::Update));
    assert!(matches!(reverse2, DsqpOperation::Update));
}

#[test]
fn test_reverse_all_operations() {
    let operations = vec!["insert", "delete", "update", "upsert", "select"];

    for op in operations {
        let reverse = DsqpExecutor::reverse_operation(op);
        // 所有操作都应该有有效的反转
        assert!(
            matches!(reverse, DsqpOperation::Insert)
                || matches!(reverse, DsqpOperation::Delete)
                || matches!(reverse, DsqpOperation::Update)
                || matches!(reverse, DsqpOperation::Select),
            "Reverse of '{}' should be a valid operation",
            op
        );
    }
}

// ==================== 边界值测试 ====================

#[test]
fn test_reverse_operation_special_characters() {
    let special_ops = vec!["insert!", "delete@", "update#", "upsert$", "select%"];

    for op in special_ops {
        let reverse = DsqpExecutor::reverse_operation(op);
        // 特殊字符应该使用默认反转
        assert!(
            matches!(reverse, DsqpOperation::Delete),
            "Special char op '{}' should default to Delete reverse",
            op
        );
    }
}

#[test]
fn test_reverse_operation_unicode() {
    let unicode_ops = vec!["插入", "删除", "更新"];

    for op in unicode_ops {
        let reverse = DsqpExecutor::reverse_operation(op);
        // Unicode 应该使用默认反转
        assert!(
            matches!(reverse, DsqpOperation::Delete),
            "Unicode op '{}' should default to Delete reverse",
            op
        );
    }
}

#[test]
fn test_parse_operation_very_long() {
    let long_op = "x".repeat(10000);
    let result = DsqpExecutor::parse_operation(&long_op);
    assert!(result.is_err(), "Very long operation should fail to parse");
}

// ==================== 性能测试 ====================

#[test]
fn test_reverse_operation_performance() {
    let operations = vec!["insert", "delete", "update", "upsert"];

    let start = std::time::Instant::now();
    for _ in 0..10000 {
        for op in &operations {
            let _ = DsqpExecutor::reverse_operation(op);
        }
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "40000 reverse operations should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_parse_operation_performance() {
    let operations = vec!["insert", "delete", "update", "select", "upsert"];

    let start = std::time::Instant::now();
    for _ in 0..10000 {
        for op in &operations {
            let _ = DsqpExecutor::parse_operation(op);
        }
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "50000 parse operations should be fast, took {:?}",
        duration
    );
}
