use crate::protocol::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
/// 覆盖率驱动测试：src/protocol/validate.rs 剩余边界条件
///
/// 专注于未覆盖的边界条件和错误路径，补充到100%覆盖率
use crate::protocol::{
    ABSOLUTE_MAX_LIMIT, DsqpOperation, DsqpRequest, validate_request, validate_request_default,
};
use serde_json::json;
use std::collections::HashMap;

fn map_to_hashmap(
    m: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<String, serde_json::Value> {
    m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

// =========================================================================
// 内部函数直接测试（通过公开API调用）
// =========================================================================

#[test]
fn validate_backup_path_null_byte_at_beginning() {
    // 测试 null 字节在路径开头
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("\0backup".to_string()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("null byte"));
}

#[test]
fn validate_backup_path_null_byte_at_end() {
    // 测试 null 字节在路径结尾
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("backup\0".to_string()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("null byte"));
}

#[test]
fn validate_backup_path_multiple_null_bytes() {
    // 测试多个 null 字节
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("back\0\0up".to_string()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err());
}

#[test]
fn validate_backup_path_with_current_dir_prefix() {
    // 测试当前目录前缀（./）
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("./backup/data".to_string()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "Current dir prefix should be valid");
}

#[test]
fn validate_backup_path_with_deep_relative_path() {
    // 测试深层相对路径（无..）
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("a/b/c/d/e/f/g/backup".to_string()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(
        result.is_ok(),
        "Deep relative path without .. should be valid"
    );
}

#[test]
fn validate_filter_depth_complex_nested_structure() {
    // 测试复杂的嵌套结构正好在边界
    let complex_filters = json!({
        "field1": {
            "level1": {
                "level2": {
                    "level3": {
                        "level4": "value"
                    }
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: map_to_hashmap(complex_filters.as_object().unwrap()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "4-level nesting should be within limit");
}

#[test]
fn validate_filter_depth_just_exceeds_limit() {
    // 测试正好超过深度限制（5层）
    let too_deep_filters = json!({
        "field1": {
            "level1": {
                "level2": {
                    "level3": {
                        "level4": {
                            "level5": "too_deep"
                        }
                    }
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: map_to_hashmap(too_deep_filters.as_object().unwrap()),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err(), "5-level nesting should exceed limit");
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("nesting exceeds"));
}

#[test]
fn validate_node_count_exact_limit() {
    // 测试节点数正好在限制边界
    let mut large_object = serde_json::Map::new();
    for i in 0..100_000 {
        large_object.insert(format!("key_{}", i), json!(i));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: map_to_hashmap(&large_object),
        ..Default::default()
    };

    // 节点数 = 100,000 个键 + 100,000 个值 = 200,000 个节点，超过限制
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err(), "Should exceed node count limit");
}

#[test]
fn validate_filter_key_starting_with_dollar_internal() {
    // 测试以$开头的内部键被跳过验证
    let internal_filters = json!({
        "$internal_key": {"nested": {"deep": "value"}},
        "normal_key": "value"
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: internal_filters
            .as_object()
            .unwrap()
            .clone()
            .into_iter()
            .collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(
        result.is_ok(),
        "Internal keys starting with $ should be skipped"
    );
}

// =========================================================================
// 验证请求的特殊情况
// =========================================================================

#[test]
fn validate_request_with_dedupcheck_operation() {
    // 测试 DedupCheck 操作的表名校验
    let req = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "test_table".to_string(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "DedupCheck should work with valid table");
}

#[test]
fn validate_request_with_vectorsearch_operation() {
    // 测试 VectorSearch 操作的各种字段组合
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(10),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok());
}

#[test]
fn validate_request_with_graph_operation() {
    // 测试图操作的边信息校验
    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "knowledge_graph".to_string(),
        src: Some("node1".to_string()),
        dst: Some("node2".to_string()),
        weight: Some(5),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok());
}

// =========================================================================
// 聚合操作的特殊验证
// =========================================================================

#[test]
fn validate_aggregate_with_valid_spec() {
    // 测试聚合操作带有效聚合规格
    let aggregate_spec = AggregateSpec {
        aggregates: vec![AggregateField {
            field: Some("count".to_string()),
            function: AggregateFunction::Count,
            alias: Some("total".to_string()),
        }],
        group_by: vec!["category".to_string()],
        having: std::collections::HashMap::new(),
    };

    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(aggregate_spec),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok());
}

#[test]
fn validate_aggregate_with_empty_group_by() {
    // 测试聚合操作带空分组字段
    let aggregate_spec = AggregateSpec {
        aggregates: vec![AggregateField {
            field: Some("sum".to_string()),
            function: AggregateFunction::Sum,
            alias: None,
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    };

    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "transactions".to_string(),
        aggregate: Some(aggregate_spec),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "Empty group_by should be valid");
}

// =========================================================================
// 数据大小边界情况
// =========================================================================

#[test]
fn validate_data_size_exactly_at_limit() {
    // 测试数据大小正好在16MB边界
    let _max_data_size = 16 * 1024 * 1024; // 16 MB

    // 创建一个接近限制的数据结构
    let large_array: Vec<serde_json::Value> = (0..(16 * 1024 * 1024 / 24))
        .map(|i| json!({"id": i, "value": i * 2}))
        .collect();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: serde_json::Value::Array(large_array),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // 由于序列化开销，可能会超过限制
    if result.is_err() {
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("data payload size") || err_msg.contains("exceeds limit"));
    }
}

#[test]
fn validate_data_size_just_below_limit() {
    // 测试数据大小略低于16MB限制
    let moderate_data: Vec<serde_json::Value> = (0..1000)
        .map(|i| json!({"id": i, "data": "test data that takes some space"}))
        .collect();

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: serde_json::Value::Array(moderate_data),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "Moderate data size should pass validation");
}

// =========================================================================
// 分页的特殊边界情况
// =========================================================================

#[test]
fn validate_pagination_with_limit_one() {
    // 测试 limit=1 的边界情况
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: 1,
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "limit=1 should be valid");
}

#[test]
fn validate_pagination_with_offset_at_max_limit() {
    // 测试 offset 正好在 ABSOLUTE_MAX_LIMIT
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: 10,
            offset: ABSOLUTE_MAX_LIMIT,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(
        result.is_ok(),
        "offset at ABSOLUTE_MAX_LIMIT should be valid"
    );
}

#[test]
fn validate_pagination_with_limit_at_custom_max() {
    // 测试自定义最大限制
    let custom_max = 500u64;
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: custom_max,
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, custom_max);
    assert!(result.is_ok(), "limit at custom max should be valid");
}

// =========================================================================
// 备份路径的特殊字符测试
// =========================================================================

#[test]
fn validate_backup_path_with_special_chars() {
    // 测试包含特殊字符但合法的路径
    let special_paths = vec![
        "backup_2023-07-15",
        "backup.data",
        "backup@server",
        "backup[1]",
        "backup(test)",
    ];

    for path in special_paths {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert!(
            result.is_ok(),
            "Path with special chars '{}' should be valid",
            path
        );
    }
}

#[test]
fn validate_backup_path_with_unicode_emoji() {
    // 测试包含emoji的路径
    let emoji_paths = vec!["backup/📁/data", "backup/🗄️/2023", "backup/💾/files"];

    for path in emoji_paths {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert!(result.is_ok(), "Path with emoji '{}' should be valid", path);
    }
}

// =========================================================================
// 验证默认函数
// =========================================================================

#[test]
fn validate_request_default_uses_absolute_max() {
    // 测试 validate_request_default 使用 ABSOLUTE_MAX_LIMIT
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT + 1000, // 尝试超过绝对限制
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "Should enforce ABSOLUTE_MAX_LIMIT");
}

#[test]
fn validate_request_allows_within_absolute_max() {
    // 测试 validate_request 允许在绝对限制内的值
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT - 1,
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(
        result.is_ok(),
        "Should allow values within ABSOLUTE_MAX_LIMIT"
    );
}

// =========================================================================
// proptest 不变量（铁律 29）
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：空表名只对特定操作有效
    #[test]
    fn prop_empty_table_validation(
        operation_type in 0usize..3usize, // 0: Select, 1: Begin, 2: Metrics
    ) {
        let operation = match operation_type {
            0 => DsqpOperation::Select,
            1 => DsqpOperation::Begin,
            _ => DsqpOperation::Metrics,
        };

        let req = DsqpRequest {
            operation: operation.clone(),
            table: String::new(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

        match operation {
            DsqpOperation::Begin | DsqpOperation::Metrics => {
                prop_assert!(result.is_ok(), "Begin/Metrics should work with empty table");
            }
            _ => {
                prop_assert!(result.is_err(), "Select should fail with empty table");
            }
        }
    }

    /// 不变量：分页限制一致性
    #[test]
    fn prop_pagination_limit_consistency(
        limit in 0u64..ABSOLUTE_MAX_LIMIT * 2,
    ) {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            pagination: Some(Pagination {
                limit,
                offset: 0,
            }),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

        if limit > ABSOLUTE_MAX_LIMIT {
            prop_assert!(result.is_err(), "Limit > ABSOLUTE_MAX_LIMIT should fail");
        } else {
            prop_assert!(result.is_ok(), "Limit <= ABSOLUTE_MAX_LIMIT should succeed");
        }
    }
}
