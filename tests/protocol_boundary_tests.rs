//! DSQP Protocol 边界值与异常值测试
//!
//! 覆盖：
//! - parse_filter 的边界条件：深度超限、条件数超限、类型不匹配
//! - validate_request 的错误分支：空 table、limit 越界、offset 超限、嵌套超限、Aggregate 无 spec
//! - DsqpOperation 的边界：空字符串、大小写、未知操作
//! - DsqpErrorCode 的全部变体构造与 Display

use pks_db::error::PksError;
use pks_db::protocol::filter::parse_filter;
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::types::{AggregateFunction, AggregateSpec, Pagination, UpdateOperation};
use pks_db::protocol::validate::{validate_request, validate_request_default, ABSOLUTE_MAX_LIMIT};
use rstest::rstest;
use serde_json::Value;
use std::collections::HashMap;

// ========================================================================
// parse_filter 边界测试
// ========================================================================

/// parse_filter 等值匹配：简单值直接作为 Eq
#[test]
fn parse_filter_eq_simple_value() {
    // Arrange
    let key = "field";
    let value = serde_json::json!("hello");

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Eq(v) => assert_eq!(v, value),
        other => panic!("期望 Eq，实际 {:?}", other),
    }
}

/// parse_filter 数字型算子：$gt 有效数字
#[test]
fn parse_filter_gt_valid_number() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$gt": 42.0 });

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Gt(v) => assert!((v - 42.0).abs() < f64::EPSILON),
        other => panic!("期望 Gt，实际 {:?}", other),
    }
}

/// parse_filter 数字型算子类型不匹配：字符串降级为 Eq(Null)
#[test]
fn parse_filter_gt_type_mismatch_degrades_to_eq_null() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$gt": "not_a_number" });

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Eq(v) => assert!(v.is_null()),
        other => panic!("期望 Eq(Null) 降级，实际 {:?}", other),
    }
}

/// parse_filter $between 需要恰好两个数字
#[test]
fn parse_filter_between_invalid_params_degrades_to_eq_null() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$between": [1.0] }); // 只有一个元素

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Eq(v) => assert!(v.is_null()),
        other => panic!("期望 Eq(Null) 降级，实际 {:?}", other),
    }
}

/// parse_filter $between 非数组参数 fallback 为等值匹配
#[test]
fn parse_filter_between_non_array_falls_back_to_eq() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$between": "not_an_array" });

    // Act
    let op = parse_filter(key, &value);

    // Assert: $between 非数组时不会进入 parse_between_op，而是 fallback 为 Eq
    match op {
        pks_db::protocol::filter::FilterOp::Eq(v) => assert_eq!(v, value),
        other => panic!("期望 Eq fallback，实际 {:?}", other),
    }
}

/// parse_filter 递归深度超限降级为 Eq(Null)
#[test]
fn parse_filter_depth_exceeded_degrades_to_eq_null() {
    // MAX_FILTER_DEPTH = 32，depth >= 32 时降级
    // 每次 parse_filter_depth 调用时先检查深度，然后递归时传递 depth + 1
    // 递归路径：$or 数组 -> 数组元素对象 -> 对象中的 $or 键值对 -> 下一层 $or 数组
    // 
    // 为了在某个递归调用中 depth >= 32，我们需要足够深的嵌套
    // 顶层调用 depth = 0
    // 第一层 $or 数组中的元素递归时 depth = 1
    // 第二层 $or 数组中的元素递归时 depth = 2
    // ...
    // 第 32 层 depth = 32，应该触发降级
    
    // 构造深度嵌套：{ "$or": [{ "$or": [{ "$or": [... 共 100 层 ...]}]}]}
    let mut nested = serde_json::json!({ "field": "value" });
    for _ in 0..100 {
        let inner = serde_json::json!([{ "$or": nested }]);
        nested = inner;
    }

    // Act: 顶层 key = "$or"
    let op = parse_filter("$or", &nested);

    // Assert: 检查是否有子节点被降级为 Eq(Null)
    // 由于深度超限是在递归中发生的，深层的节点会被降级为 Eq(Null)
    // 我们可以通过 Debug 输出检查是否包含 Eq(Null)
    let debug_str = format!("{:?}", op);
    assert!(
        debug_str.contains("Eq(Null)"),
        "深度超限应导致某些节点降级为 Eq(Null)，实际: {}",
        debug_str
    );
}

/// parse_filter 简单逻辑算子数组形式
#[test]
fn parse_filter_or_array_form() {
    // Arrange
    let value = serde_json::json!([
        { "field1": "value1" },
        { "field2": "value2" }
    ]);

    // Act
    let op = parse_filter("$or", &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Or(conditions) => {
            assert_eq!(conditions.len(), 2);
        }
        other => panic!("期望 Or，实际 {:?}", other),
    }
}

/// parse_filter $size 边界值：0
#[test]
fn parse_filter_size_zero() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$size": 0 });

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Size(v) => assert_eq!(v, 0),
        other => panic!("期望 Size(0)，实际 {:?}", other),
    }
}

/// parse_filter 未知算子 fallback 为等值匹配
#[test]
fn parse_filter_unknown_operator_fallback_to_eq() {
    // Arrange
    let key = "field";
    let value = serde_json::json!({ "$unknown_operator": "some_value" });

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        pks_db::protocol::filter::FilterOp::Eq(v) => assert_eq!(v, value),
        other => panic!("未知算子应 fallback 为 Eq(整个对象)，实际 {:?}", other),
    }
}

// ========================================================================
// validate_request 错误分支测试
// ========================================================================

/// validate_request：空 table 返回错误
#[test]
fn validate_request_empty_table_error() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: String::new(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(msg.contains("empty"), "错误消息应包含 'empty': {}", msg);
        }
        other => panic!("期望 ValidationError('table is empty')，实际 {:?}", other),
    }
}

/// validate_request：Metrics/Backup/Restore 操作不需要 table
#[rstest]
#[case(DsqpOperation::Metrics)]
#[case(DsqpOperation::Backup)]
#[case(DsqpOperation::Restore)]
fn validate_request_no_table_allowed_for_specific_ops(#[case] op: DsqpOperation) {
    // Arrange
    let req = DsqpRequest {
        operation: op,
        table: String::new(),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "{:?} 操作应允许空 table", result);
}

/// validate_request：limit 为 0 返回错误
#[test]
fn validate_request_limit_zero_error() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination { limit: 0, offset: 0 }),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::CapacityExceeded(msg)) => {
            assert!(msg.contains("limit"), "错误消息应包含 'limit': {}", msg);
        }
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// validate_request：limit 超过绝对上限返回错误
#[test]
fn validate_request_limit_exceeded_error() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT + 1,
            offset: 0,
        }),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::CapacityExceeded(msg)) => {
            assert!(msg.contains("limit"), "错误消息应包含 'limit': {}", msg);
        }
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// validate_request：offset 超过绝对上限返回错误
#[test]
fn validate_request_offset_exceeded_error() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: 100,
            offset: ABSOLUTE_MAX_LIMIT + 1,
        }),
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::CapacityExceeded(msg)) => {
            assert!(msg.contains("offset"), "错误消息应包含 'offset': {}", msg);
        }
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// validate_request：limit 边界值（刚好等于上限）应该通过
#[test]
fn validate_request_limit_at_max_allowed() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT,
            offset: 0,
        }),
        ..Default::default()
    };

    // Act + Assert
    assert!(validate_request_default(&req).is_ok());
}

/// validate_request：filter 嵌套深度超限返回错误
#[test]
fn validate_request_filter_nesting_exceeded() {
    // Arrange: 构造深度嵌套的 JSON 对象（max_depth = 4）
    let mut nested = serde_json::json!("leaf");
    // 嵌套 10 层（超过 max_depth = 4）
    for _ in 0..10 {
        nested = serde_json::json!({ "level": nested });
    }

    let mut filters = HashMap::new();
    filters.insert("deep_field".to_string(), nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(
                msg.contains("nesting") || msg.contains("depth"),
                "错误消息应包含嵌套相关信息: {}",
                msg
            );
        }
        other => panic!("期望 ValidationError 嵌套超限，实际 {:?}", other),
    }
}

/// validate_request：Aggregate 操作需要 aggregate spec
#[test]
fn validate_request_aggregate_missing_spec_error() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test_table".to_string(),
        aggregate: None, // 缺少 aggregate spec
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(
                msg.contains("Aggregate") || msg.contains("aggregate"),
                "错误消息应包含 'Aggregate': {}",
                msg
            );
        }
        other => panic!("期望 ValidationError 缺少 aggregate spec，实际 {:?}", other),
    }
}

/// validate_request：Aggregate 操作带 spec 应该通过
#[test]
fn validate_request_aggregate_with_spec_ok() {
    // Arrange
    use pks_db::protocol::types::{AggregateField, AggregateFunction};

    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test_table".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("id".to_string()),
                alias: None,
            }],
            group_by: Vec::new(),
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    // Act + Assert
    assert!(validate_request_default(&req).is_ok());
}

/// validate_request：正常请求应该通过
#[test]
fn validate_request_normal_request_ok() {
    // Arrange
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: 100,
            offset: 0,
        }),
        ..Default::default()
    };

    // Act + Assert
    assert!(validate_request_default(&req).is_ok());
}

/// validate_request：以 _ 或 $ 开头的 filter key 跳过深度检查
#[rstest]
#[case("_internal_field")]
#[case("$system_field")]
fn validate_request_filter_with_underscore_or_dollar_prefix_skips_depth_check(#[case] key: &str) {
    // Arrange: 即使深度嵌套，只要 key 以 _ 或 $ 开头就跳过
    let mut nested = serde_json::json!("leaf");
    for _ in 0..10 {
        nested = serde_json::json!({ "level": nested });
    }

    let mut filters = HashMap::new();
    filters.insert(key.to_string(), nested);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        filters,
        ..Default::default()
    };

    // Act + Assert
    assert!(
        validate_request_default(&req).is_ok(),
        "key '{}' 应该跳过深度检查",
        key
    );
}

// ========================================================================
// DsqpOperation 边界测试
// ========================================================================

/// DsqpOperation Display 与规范名称一致性检查
#[rstest]
#[case(DsqpOperation::Select, "select")]
#[case(DsqpOperation::Insert, "insert")]
#[case(DsqpOperation::Upsert, "upsert")]
#[case(DsqpOperation::Update, "update")]
#[case(DsqpOperation::Delete, "delete")]
#[case(DsqpOperation::Aggregate, "aggregate")]
#[case(DsqpOperation::VectorSearch, "vectorsearch")]
#[case(DsqpOperation::TextSearch, "textsearch")]
#[case(DsqpOperation::HybridSearch, "hybridsearch")]
#[case(DsqpOperation::Metrics, "metrics")]
#[case(DsqpOperation::Backup, "backup")]
#[case(DsqpOperation::Restore, "restore")]
#[case(DsqpOperation::DropTable, "drop_table")]
fn dsqp_operation_display_matches_spec(#[case] op: DsqpOperation, #[case] expected: &str) {
    // Act
    let display = format!("{}", op);

    // Assert
    assert_eq!(display, expected);
}

/// DsqpOperation::all_operation_names 返回非空列表
#[test]
fn dsqp_operation_all_names_non_empty() {
    // Act
    let names = DsqpOperation::all_operation_names();

    // Assert
    assert!(!names.is_empty());
    assert!(names.contains(&"select"));
    assert!(names.contains(&"insert"));
    assert!(names.contains(&"aggregate"));
}

/// DsqpOperation serde 序列化/反序列化一致性
#[test]
fn dsqp_operation_serde_roundtrip() {
    // Arrange
    let op = DsqpOperation::VectorSearch;

    // Act
    let serialized = serde_json::to_string(&op).expect("序列化失败");
    let deserialized: DsqpOperation = serde_json::from_str(&serialized).expect("反序列化失败");

    // Assert
    assert_eq!(deserialized, op);
    assert_eq!(serialized, "\"vectorsearch\"");
}

// ========================================================================
// DsqpErrorCode 变体构造与 Display 测试
// ========================================================================

/// DsqpErrorCode as_str 返回正确的错误码字符串
#[rstest]
#[case(DsqpErrorCode::TableNotFound, "TABLE_NOT_FOUND")]
#[case(DsqpErrorCode::FieldNotFound, "FIELD_NOT_FOUND")]
#[case(DsqpErrorCode::OperationNotSupported, "OPERATION_NOT_SUPPORTED")]
#[case(DsqpErrorCode::InvalidFilter, "INVALID_FILTER")]
#[case(DsqpErrorCode::InvalidType, "INVALID_TYPE")]
#[case(DsqpErrorCode::MissingRequired, "MISSING_REQUIRED")]
#[case(DsqpErrorCode::DuplicateKey, "DUPLICATE_KEY")]
#[case(DsqpErrorCode::NotFound, "NOT_FOUND")]
#[case(DsqpErrorCode::InvalidRequest, "INVALID_REQUEST")]
#[case(DsqpErrorCode::CapacityExceeded, "CAPACITY_EXCEEDED")]
#[case(DsqpErrorCode::EngineError, "ENGINE_ERROR")]
#[case(DsqpErrorCode::Timeout, "TIMEOUT")]
#[case(DsqpErrorCode::InternalError, "INTERNAL_ERROR")]
fn dsqp_error_code_as_str_matches_spec(#[case] code: DsqpErrorCode, #[case] expected: &str) {
    // Act + Assert
    assert_eq!(code.as_str(), expected);
}

/// DsqpErrorCode 未知错误码保留原值
#[test]
fn dsqp_error_code_unknown_preserves_original_value() {
    // Arrange
    let code = DsqpErrorCode::Unknown("NEW_FUTURE_ERROR_CODE".to_string());

    // Act + Assert
    assert_eq!(code.as_str(), "NEW_FUTURE_ERROR_CODE");
}

/// DsqpErrorCode retryable 判定正确
#[rstest]
#[case(DsqpErrorCode::ConfirmRequired, true)]
#[case(DsqpErrorCode::EngineError, true)]
#[case(DsqpErrorCode::Timeout, true)]
#[case(DsqpErrorCode::ServiceUnavailable, true)]
#[case(DsqpErrorCode::RateLimited, true)]
#[case(DsqpErrorCode::TransactionConflict, true)]
#[case(DsqpErrorCode::TransactionTimeout, true)]
#[case(DsqpErrorCode::TableNotFound, false)]
#[case(DsqpErrorCode::InvalidFilter, false)]
#[case(DsqpErrorCode::InternalError, false)]
fn dsqp_error_code_retryable_matches_spec(#[case] code: DsqpErrorCode, #[case] expected: bool) {
    // Act + Assert
    assert_eq!(code.retryable(), expected);
}

/// DsqpErrorCode serde 序列化/反序列化 roundtrip
#[test]
fn dsqp_error_code_serde_roundtrip() {
    // Arrange
    let code = DsqpErrorCode::InvalidFilter;

    // Act
    let serialized = serde_json::to_string(&code).expect("序列化失败");
    let deserialized: DsqpErrorCode = serde_json::from_str(&serialized).expect("反序列化失败");

    // Assert
    assert_eq!(deserialized, code);
    assert_eq!(serialized, "\"INVALID_FILTER\"");
}

/// DsqpErrorCode 反序列化兼容旧的 snake_case 命名
#[test]
fn dsqp_error_code_deserialize_backward_compatible_snake_case() {
    // Act
    let code: DsqpErrorCode = serde_json::from_str("\"table_not_found\"").expect("反序列化失败");

    // Assert
    assert_eq!(code, DsqpErrorCode::TableNotFound);
}

/// DsqpErrorCode 反序列化兼容旧的 PascalCase 命名
#[test]
fn dsqp_error_code_deserialize_backward_compatible_pascal_case() {
    // Act
    let code: DsqpErrorCode = serde_json::from_str("\"TableNotFound\"").expect("反序列化失败");

    // Assert
    assert_eq!(code, DsqpErrorCode::TableNotFound);
}

// ========================================================================
// UpdateOperation 边界测试
// ========================================================================

/// parse_update_operation 返回 None 当操作未知
#[test]
fn parse_update_operation_unknown_returns_none() {
    // Arrange
    use pks_db::protocol::filter::parse_update_operation;

    let value = serde_json::json!({ "$unknown_op": 42 });

    // Act
    let result = parse_update_operation(&value);

    // Assert
    assert!(result.is_none());
}

/// parse_update_operation $set 返回 Set
#[test]
fn parse_update_operation_set_ok() {
    // Arrange
    use pks_db::protocol::filter::parse_update_operation;

    let value = serde_json::json!({ "$set": { "field": "value" } });

    // Act
    let result = parse_update_operation(&value);

    // Assert
    match result {
        Some(UpdateOperation::Set(v)) => {
            assert_eq!(v, serde_json::json!({ "field": "value" }));
        }
        other => panic!("期望 Set，实际 {:?}", other),
    }
}

/// parse_update_operation $unset 返回 Unset
#[test]
fn parse_update_operation_unset_ok() {
    // Arrange
    use pks_db::protocol::filter::parse_update_operation;

    let value = serde_json::json!({ "$unset": "field" });

    // Act
    let result = parse_update_operation(&value);

    // Assert
    match result {
        Some(UpdateOperation::Unset) => {} // 正确
        other => panic!("期望 Unset，实际 {:?}", other),
    }
}

/// parse_update_operation 数值型算子非数字返回 None
#[test]
fn parse_update_operation_numeric_non_number_returns_none() {
    // Arrange
    use pks_db::protocol::filter::parse_update_operation;

    let value = serde_json::json!({ "$add": "not_a_number" });

    // Act
    let result = parse_update_operation(&value);

    // Assert
    assert!(result.is_none(), "非数字数值型算子应返回 None");
}

// ========================================================================
// DsqpRequest data 访问器边界测试
// ========================================================================

/// DsqpRequest::data_map 空对象返回空 HashMap
#[test]
fn dsqp_request_data_map_empty_object_returns_empty() {
    // Arrange
    let req = DsqpRequest {
        data: Value::Object(serde_json::Map::new()),
        ..Default::default()
    };

    // Act
    let map = req.data_map();

    // Assert
    assert!(map.is_empty());
}

/// DsqpRequest::data_map 数组返回第一个元素
#[test]
fn dsqp_request_data_map_array_returns_first() {
    // Arrange
    let req = DsqpRequest {
        data: serde_json::json!([
            { "field1": "value1" },
            { "field2": "value2" }
        ]),
        ..Default::default()
    };

    // Act
    let map = req.data_map();

    // Assert
    assert_eq!(map.get("field1"), Some(&serde_json::json!("value1")));
}

/// DsqpRequest::data_array 单对象返回单元素数组
#[test]
fn dsqp_request_data_array_single_object_returns_array() {
    // Arrange
    let req = DsqpRequest {
        data: serde_json::json!({ "field": "value" }),
        ..Default::default()
    };

    // Act
    let arr = req.data_array();

    // Assert
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0].get("field"), Some(&serde_json::json!("value")));
}

/// DsqpRequest::is_bulk 对象返回 false，数组返回 true
#[test]
fn dsqp_request_is_bulk_correctly_detects() {
    // Arrange
    let req_object = DsqpRequest {
        data: serde_json::json!({ "field": "value" }),
        ..Default::default()
    };
    let req_array = DsqpRequest {
        data: serde_json::json!([{ "field": "value" }]),
        ..Default::default()
    };

    // Act + Assert
    assert!(!req_object.is_bulk());
    assert!(req_array.is_bulk());
}

// ========================================================================
// AggregateFunction 边界测试
// ========================================================================

/// AggregateFunction serde roundtrip
#[rstest]
#[case(AggregateFunction::Count, "count")]
#[case(AggregateFunction::CountDistinct, "count_distinct")]
#[case(AggregateFunction::Sum, "sum")]
#[case(AggregateFunction::Avg, "avg")]
#[case(AggregateFunction::Max, "max")]
#[case(AggregateFunction::Min, "min")]
fn aggregate_function_serde_roundtrip(
    #[case] func: AggregateFunction,
    #[case] expected_str: &str,
) {
    // Act
    let serialized = serde_json::to_string(&func).expect("序列化失败");
    let deserialized: AggregateFunction =
        serde_json::from_str(&serialized).expect("反序列化失败");

    // Assert
    assert_eq!(deserialized, func);
    assert_eq!(serialized, format!("\"{}\"", expected_str));
}
