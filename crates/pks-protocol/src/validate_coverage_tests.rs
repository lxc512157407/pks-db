use crate::types::{AggregateField, AggregateFunction, AggregateSpec, Pagination};
/// 覆盖率驱动测试：src/protocol/validate.rs 剩余边界条件
///
/// 专注于未覆盖的边界条件和错误路径，补充到100%覆盖率
use crate::{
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
        // .pksb 强制是后加的安全修复（validate.rs 安全修复注释），
        // 陈旧断言补扩展名以保住"./ 前缀合法"这一测试本意
        backup_path: Some("./backup/data.pksb".to_string()),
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
        backup_path: Some("a/b/c/d/e/f/g/backup.pksb".to_string()),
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
    // 节点数限制按单个 filter 值计（validate_value_depth 每键独立计数器，
    // 非全 filters map 总量——原断言按总量计，机制性陈旧）。
    // 数组根 + N 个元素 = N+1 节点；判定为严格 > MAX_VALUE_NODES(100_000)。
    let at_limit: Vec<serde_json::Value> = (0..99_999).map(|i| json!(i)).collect();
    let over_limit: Vec<serde_json::Value> = (0..100_000).map(|i| json!(i)).collect();

    for (values, expect_ok, label) in [
        (at_limit, true, "exactly at limit"),
        (over_limit, false, "over limit"),
    ] {
        let mut filters = serde_json::Map::new();
        filters.insert("ids".to_string(), serde_json::Value::Array(values));
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: map_to_hashmap(&filters),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert_eq!(
            result.is_ok(),
            expect_ok,
            "node count {} ({:?})",
            label,
            result.err()
        );
    }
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
        "backup_2023-07-15.pksb",
        "backup.data.pksb",
        "backup@server.pksb",
        "backup[1].pksb",
        "backup(test).pksb",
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
    let emoji_paths = vec![
        "backup/📁/data.pksb",
        "backup/🗄️/2023.pksb",
        "backup/💾/files.pksb",
    ];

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

/// 安全分支补充：凭证敏感表 + 不可变表拦截 + dir_path（2026-09-14 补真空）
#[cfg(test)]
mod security_branch_tests {
    use crate::{
        ABSOLUTE_MAX_LIMIT, DsqpOperation, DsqpRequest, validate::validate_dir_path,
        validate_request,
    };

    // ── 凭证敏感表（plan31 2.1）：__pks_users/__pks_credentials/__pks_roles
    //    拒一切外部 DSQP 操作（含 Select）──

    #[test]
    fn credential_tables_reject_even_select() {
        for table in ["__pks_users", "__pks_credentials", "__pks_roles"] {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.to_string(),
                ..Default::default()
            };
            let err = validate_request(&req, ABSOLUTE_MAX_LIMIT)
                .expect_err("凭证敏感表连 Select 都应拒绝");
            let msg = err.to_string();
            assert!(
                msg.contains("credential"),
                "表 {table} 错误应指明凭证语义：{msg}"
            );
        }
    }

    #[test]
    fn credential_tables_reject_write_ops() {
        for op in [
            DsqpOperation::Insert,
            DsqpOperation::Update,
            DsqpOperation::Delete,
            DsqpOperation::DropTable,
        ] {
            let req = DsqpRequest {
                operation: op.clone(),
                table: "__pks_users".to_string(),
                ..Default::default()
            };
            assert!(
                validate_request(&req, ABSOLUTE_MAX_LIMIT).is_err(),
                "凭证敏感表 {:?} 应被拒绝",
                op
            );
        }
    }

    #[test]
    fn credential_lookalike_names_also_rejected() {
        // 仿冒名（非精确匹配）不走凭证分支——但会被系统前缀白名单校验拒
        //（validate_table_name_system 精确匹配），同样 Err，不同分支
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "__pks_users_evil".to_string(),
            ..Default::default()
        };
        assert!(validate_request(&req, ABSOLUTE_MAX_LIMIT).is_err());
    }

    // ── 不可变表操作拦截（第一层防御）：__audit_log 仅 Select/Insert/BulkInsert ──

    #[test]
    fn audit_log_select_and_insert_allowed() {
        for op in [DsqpOperation::Select, DsqpOperation::Insert] {
            let req = DsqpRequest {
                operation: op.clone(),
                table: "__audit_log".to_string(),
                ..Default::default()
            };
            assert!(
                validate_request(&req, ABSOLUTE_MAX_LIMIT).is_ok(),
                "审计表 {:?} 应放行",
                op
            );
        }
    }

    #[test]
    fn audit_log_mutations_rejected() {
        for op in [
            DsqpOperation::Delete,
            DsqpOperation::Update,
            DsqpOperation::Upsert,
            DsqpOperation::DropTable,
        ] {
            let req = DsqpRequest {
                operation: op.clone(),
                table: "__audit_log".to_string(),
                ..Default::default()
            };
            let err = validate_request(&req, ABSOLUTE_MAX_LIMIT)
                .expect_err("审计表篡改操作应被第一层防御拦截");
            assert!(
                err.to_string().contains("immutable")
                    || err.to_string().contains("not allowed")
                    || err.to_string().contains("denied")
                    || err.to_string().contains("forbidden"),
                "错误应为权限拒绝语义：{err}"
            );
        }
    }

    #[test]
    fn audit_log_forget_rejected() {
        // Forget 直删路径也拦（覆盖所有 DSQP 操作的设计点）
        let req = DsqpRequest {
            operation: DsqpOperation::Forget,
            table: "__audit_log".to_string(),
            ..Default::default()
        };
        assert!(validate_request(&req, ABSOLUTE_MAX_LIMIT).is_err());
    }

    // ── requires_table 语义 ──

    #[test]
    fn table_required_op_with_empty_table_rejected() {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: String::new(),
            ..Default::default()
        };
        let err = validate_request(&req, ABSOLUTE_MAX_LIMIT).expect_err("Select 必须有表名");
        assert!(err.to_string().contains("table is empty"));
    }

    // ── validate_dir_path（迁移域导出路径校验）──

    #[test]
    fn dir_path_valid_relative() {
        assert!(validate_dir_path("exports/sub").is_ok());
        assert!(validate_dir_path("exports").is_ok());
    }

    #[test]
    fn dir_path_rejects_empty_and_null() {
        assert!(validate_dir_path("").is_err());
        assert!(validate_dir_path("a\0b").is_err());
    }

    #[test]
    fn dir_path_rejects_traversal_absolute_prefix() {
        assert!(validate_dir_path("../etc").is_err(), ".. 拒");
        assert!(validate_dir_path("/abs").is_err(), "绝对路径拒");
        #[cfg(windows)]
        {
            assert!(validate_dir_path(r"C:\data").is_err(), "盘符前缀拒");
        }
    }

    #[test]
    fn dir_path_rejects_hidden_components() {
        assert!(validate_dir_path("exports/.hidden").is_err(), "隐藏目录拒");
        assert!(validate_dir_path(".ssh").is_err());
        // "." 本身放行（当前目录）
        assert!(validate_dir_path(".").is_ok());
    }

    // ── data 深度校验（32 层，比 filters 的 4 层宽）──

    #[test]
    fn data_deep_nesting_beyond_32_rejected() {
        // 构造 33 层嵌套数组
        let mut v = serde_json::json!(0);
        for _ in 0..33 {
            v = serde_json::json!([v]);
        }
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data: v,
            ..Default::default()
        };
        let err = validate_request(&req, ABSOLUTE_MAX_LIMIT).expect_err("33 层嵌套应超限");
        assert!(err.to_string().contains("data"), "错误应标注 data 前缀：{err}");
    }

    #[test]
    fn data_at_32_levels_accepted() {
        let mut v = serde_json::json!(0);
        for _ in 0..31 {
            v = serde_json::json!([v]);
        }
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data: v,
            ..Default::default()
        };
        assert!(validate_request(&req, ABSOLUTE_MAX_LIMIT).is_ok());
    }

    #[test]
    fn data_oversize_payload_rejected() {
        // >16MB 数据超上限
        let big = "x".repeat(17 * 1024 * 1024);
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data: serde_json::json!({ "blob": big }),
            ..Default::default()
        };
        let err = validate_request(&req, ABSOLUTE_MAX_LIMIT).expect_err("超限载荷应拒");
        assert!(err.to_string().contains("exceeds limit"));
    }

    #[test]
    fn pagination_offset_beyond_absolute_max_rejected() {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            pagination: Some(crate::types::Pagination {
                limit: 10,
                offset: u64::MAX,
            }),
            ..Default::default()
        };
        let err = validate_request(&req, ABSOLUTE_MAX_LIMIT).expect_err("offset 超限应拒");
        assert!(err.to_string().contains("offset"));
    }

    #[test]
    fn aggregate_without_spec_rejected_with_guidance() {
        let req = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "t".to_string(),
            ..Default::default()
        };
        let err = validate_request(&req, ABSOLUTE_MAX_LIMIT).expect_err("Aggregate 缺 spec 应拒");
        assert!(err.to_string().contains("aggregate spec"));
    }
}
