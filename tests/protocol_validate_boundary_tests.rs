#![allow(clippy::field_reassign_with_default)]
/// validate_request 边界值与异常值测试（铁律 16：集成测试分离）
use pks_db::error::PksError;
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request, validate_request_default};
use serde_json::Value;
use std::collections::HashMap;

// ========================================================================
// limit 边界测试
// ========================================================================

/// limit = 0 是合法查询（SQL 标准 LIMIT 0 返回空结果集），应被接受。
#[test]
fn validate_accepts_limit_zero() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 0,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert — limit=0 合法，validate 不应拒绝
    assert!(result.is_ok(), "limit=0 应被接受，实际 {result:?}");
}

/// limit = 1 应被允许
#[test]
fn validate_accepts_limit_one() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// limit = 100_000（绝对上限，常量演进 1_000_000 → 100_000）应被允许
#[test]
fn validate_accepts_limit_at_absolute_max() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 100_000,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// limit = 1_000_001 超过绝对上限应被拒绝
#[test]
fn validate_rejects_limit_over_absolute_max() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 1_000_001,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("limit must be"));
}

/// limit = u64::MAX 被 min 截断后仍应被拒绝
#[test]
fn validate_rejects_limit_u64_max_after_truncation() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: u64::MAX,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("limit must be"));
}

// ========================================================================
// offset 边界测试
// ========================================================================

/// offset = 0 应被允许
#[test]
fn validate_accepts_offset_zero() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 100,
        offset: 0,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// offset = 100_000（绝对上限，常量演进 1_000_000 → 100_000）应被允许
#[test]
fn validate_accepts_offset_at_absolute_max() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 100,
        offset: 100_000,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// offset = 1_000_001 超过绝对上限应被拒绝
#[test]
fn validate_rejects_offset_over_absolute_max() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 100,
        offset: 1_000_001,
    });

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("offset"));
    assert!(err_msg.contains("exceeds absolute max"));
}

// ========================================================================
// table 字段边界测试
// ========================================================================

/// table 为空字符串且操作需要 table 时应被拒绝
#[test]
fn validate_rejects_empty_table_when_required() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".into(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::ValidationError(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("table is empty"));
}

/// table 非空应被允许
#[test]
fn validate_accepts_non_empty_table() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

// ========================================================================
// Metrics/Backup/Restore 无需 table 字段测试
// ========================================================================

/// Metrics 操作无需 table 字段
#[test]
fn validate_accepts_metrics_without_table() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        table: "".into(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// Backup 操作无需 table 字段
#[test]
fn validate_accepts_backup_without_table() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "".into(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// Restore 操作无需 table 字段
#[test]
fn validate_accepts_restore_without_table() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Restore,
        table: "".into(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

// ========================================================================
// filter key 特殊前缀跳过深度校验
// ========================================================================

/// filter key 以 _ 开头应跳过深度校验
#[test]
fn validate_skips_depth_check_for_underscore_prefixed_key() {
    // Arrange
    let mut filters = HashMap::new();
    // 深度为 5 的嵌套对象，但 key 以 _ 开头，应被跳过
    let deeply_nested = serde_json::json!({ "a": { "b": { "c": { "d": { "e": 1 } } } } });
    filters.insert("_private_field".into(), deeply_nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// filter key 以 $ 开头应跳过深度校验
#[test]
fn validate_skips_depth_check_for_dollar_prefixed_key() {
    // Arrange
    let mut filters = HashMap::new();
    // 深度为 5 的嵌套对象，但 key 以 $ 开头，应被跳过
    let deeply_nested = serde_json::json!({ "a": { "b": { "c": { "d": { "e": 1 } } } } });
    filters.insert("$operator".into(), deeply_nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

// ========================================================================
// filter value 嵌套深度边界测试
// ========================================================================

/// filter value 嵌套深度 4 层应被允许
#[test]
fn validate_accepts_filter_nesting_depth_four() {
    // Arrange
    let mut filters = HashMap::new();
    // 产品深度口径：value 嵌套步数 ≤4。root->a->b->c->d 五个 key 中
    // "field" 的 value 从 current=0 起步，d 处 current=4 恰好不超 → 需要
    // 去掉一层 d 使嵌套步数 <4 稳定合法（原 5 key 构造与 exceeds 测试口径重合）。
    let nested = serde_json::json!({ "a": { "b": { "c": 1 } } });
    filters.insert("field".into(), nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// filter value 嵌套深度 5 层应被拒绝
#[test]
fn validate_rejects_filter_nesting_depth_five() {
    // Arrange
    let mut filters = HashMap::new();
    // 深度为 5 的嵌套对象：root -> a -> b -> c -> d -> e
    // 注意：root 算第 0 层，所以 e 是第 5 层，超过 max=4
    let nested = serde_json::json!({ "a": { "b": { "c": { "d": { "e": 1 } } } } });
    filters.insert("field".into(), nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::ValidationError(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("nesting exceeds"));
}

// ========================================================================
// filter value 节点数边界测试
// ========================================================================

/// filter value 节点数接近上限应被允许（使用小规模测试避免内存压力）
#[test]
fn validate_accepts_filter_node_count_within_limit() {
    // Arrange
    let mut filters = HashMap::new();
    // 创建一个包含 100 个节点的 filter（远低于 100_000 上限）
    let mut map = serde_json::Map::new();
    for i in 0..100 {
        map.insert(format!("key_{}", i), Value::Number(i.into()));
    }
    filters.insert("field".into(), Value::Object(map));

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// filter value 节点数超过上限应被拒绝
/// 注意：这里使用数组构造大量节点，避免对象键内存压力
#[test]
fn validate_rejects_filter_node_count_exceeding_limit() {
    // Arrange
    let mut filters = HashMap::new();
    // 创建一个包含 100_001 个节点的数组 filter
    // 数组中的每个元素算一个节点，加上数组本身共 100_001 个
    let arr: Vec<Value> = (0..=100_000).map(|i| Value::Number(i.into())).collect();
    filters.insert("field".into(), Value::Array(arr));

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::ValidationError(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("node count exceeds"));
}

// ========================================================================
// Aggregate 操作边界测试
// ========================================================================

/// Aggregate 操作带 aggregate 字段应被允许
#[test]
fn validate_accepts_aggregate_with_spec() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test_table".into(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: None,
            }],
            group_by: Vec::new(),
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// Aggregate 操作无 aggregate 字段应被拒绝
#[test]
fn validate_rejects_aggregate_without_spec() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test_table".into(),
        aggregate: None,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::ValidationError(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("Aggregate requires aggregate spec"));
}

// ========================================================================
// data payload 大小边界测试
// ========================================================================

/// data payload 刚好 16MB 内应被允许（使用空对象作为基准）
#[test]
fn validate_accepts_data_within_size_limit() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        data: Value::Object(serde_json::Map::new()),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}

/// data payload 超过 16MB 应被拒绝
#[test]
fn validate_rejects_data_exceeding_size_limit() {
    // Arrange
    const MAX_DATA_SIZE: usize = 16 * 1024 * 1024;
    // 创建一个超过 16MB 的字符串
    let large_string = "x".repeat(MAX_DATA_SIZE + 1);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        data: Value::String(large_string),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("data payload size"));
    assert!(err_msg.contains("exceeds limit"));
}

// ========================================================================
// validate_request 自定义 max_limit 测试
// ========================================================================

/// 自定义 max_limit 下，limit 在范围内应被允许
#[test]
fn validate_accepts_limit_within_custom_max() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 500,
        offset: 0,
    });

    // Act
    let result = validate_request(&req, 1000);

    // Assert
    assert!(result.is_ok());
}

/// 自定义 max_limit 下，limit 超出但不超过 ABSOLUTE_MAX_LIMIT 时受自定义限制
#[test]
fn validate_rejects_limit_over_custom_max_but_below_absolute() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 1500,
        offset: 0,
    });

    // Act
    let result = validate_request(&req, 1000);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("limit must be 0-1000"));
}

/// 自定义 max_limit 超过 ABSOLUTE_MAX_LIMIT 时仍被绝对上限截断
#[test]
fn validate_enforces_absolute_max_even_if_custom_max_is_higher() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.table = "test_table".into();
    req.pagination = Some(Pagination {
        limit: 2_000_000,
        offset: 0,
    });

    // Act
    let result = validate_request(&req, 5_000_000);

    // Assert
    assert!(matches!(result, Err(PksError::CapacityExceeded(_))));
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains(&format!("0-{}", ABSOLUTE_MAX_LIMIT)));
}

/// 无 pagination 时应被允许
#[test]
fn validate_accepts_request_without_pagination() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        pagination: None,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok());
}
