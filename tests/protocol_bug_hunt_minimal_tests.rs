/// 最小化边界值测试 - 专注于发现关键bug
///
/// 避免复杂类型，专注于发现实际的安全问题和边界错误
use pks_db::protocol::*;
use serde_json::json;

// =========================================================================
// 关键数值边界测试
// =========================================================================

#[test]
fn bug_hunt_u64_max_limit_overflow() {
    // BUG搜索：u64::MAX可能导致整数溢出
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(types::Pagination {
            limit: u64::MAX,
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, u64::MAX);
    // 如果接受u64::MAX，下游计算可能会溢出
    if result.is_ok() {
        println!("POTENTIAL BUG: u64::MAX limit accepted - may cause overflow");
    } else {
        println!("SAFE: u64::MAX limit rejected");
    }
}

#[test]
fn bug_hunt_offset_limit_sum_overflow() {
    // BUG搜索：offset + limit 可能溢出
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(types::Pagination {
            limit: u64::MAX / 2 + 1,
            offset: u64::MAX / 2 + 1,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: offset + limit overflow not detected");
    }
}

#[test]
fn bug_hunt_top_k_zero_division() {
    // BUG搜索：top_k=0可能导致除零错误
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(0),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    match result {
        Ok(_) => println!("POTENTIAL BUG: top_k=0 accepted - check for division by zero"),
        Err(_) => println!("SAFE: top_k=0 rejected"),
    }
}

#[test]
fn bug_hunt_nan_infinity_scores() {
    // BUG搜索：NaN和Infinity可能导致比较问题
    let special_values = vec![
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "NegInfinity"),
    ];

    for (value, name) in special_values {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(value as f32),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "POTENTIAL BUG: {} score_threshold accepted - may cause comparison issues",
                name
            );
        }
    }
}

// =========================================================================
// 路径遍历和安全测试
// =========================================================================

#[test]
fn bug_hunt_path_traversal_basic() {
    // BUG搜索：基础路径遍历攻击
    let traversal_attempts = vec!["../backup", "..\\backup", "....//backup", "./../backup"];

    for path in traversal_attempts {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!("POTENTIAL BUG: Path traversal '{}' not detected", path);
        }
    }
}

#[test]
fn bug_hunt_absolute_path_bypass() {
    // BUG搜索：绝对路径绕过
    let absolute_paths = vec![
        "/etc/passwd",
        "C:\\Windows\\System32\\config",
        "/absolute/backup/path",
    ];

    for path in absolute_paths {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!("POTENTIAL BUG: Absolute path '{}' accepted", path);
        }
    }
}

#[test]
fn bug_hunt_null_byte_injection() {
    // BUG搜索：null字节注入
    let null_byte_strings = vec!["backup\0data", "\0backup", "back\0up"];

    for path in null_byte_strings {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!("POTENTIAL BUG: Null byte in '{}' not detected", path);
        }
    }
}

#[test]
fn bug_hunt_control_character_injection() {
    // BUG搜索：控制字符注入
    let control_strings = vec![
        "field\n\rvalue",
        "field\t\tvalue",
        "field\x00value",
        "field\x1bvalue", // ESC
    ];

    for test_str in control_strings {
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), json!(test_str));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "Control chars in filters accepted: {:?}",
                test_str.escape_debug()
            );
        }
    }
}

// =========================================================================
// 内存和资源耗尽测试
// =========================================================================

#[test]
fn bug_hunt_deep_nesting_stack_overflow() {
    // BUG搜索：深度嵌套可能导致栈溢出
    let deep_json = json!({
        "l1": {"l2": {"l3": {"l4": {"l5": {"l6": "too_deep"}}}}}
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: deep_json.as_object().unwrap().clone().into_iter().collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!(
            "POTENTIAL BUG: Very deep nesting (6+ levels) accepted - may cause stack overflow"
        );
    }
}

#[test]
fn bug_hunt_wide_structure_cpu_exhaustion() {
    // BUG搜索：宽结构可能导致CPU耗尽
    let mut wide_obj = serde_json::Map::new();
    for i in 0..50_000 {
        wide_obj.insert(format!("key_{}", i), json!(i));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: wide_obj.into_iter().collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!(
            "POTENTIAL BUG: Very wide structure (50K keys) accepted - may cause CPU exhaustion"
        );
    }
}

#[test]
fn bug_hunt_zero_width_unicode_injection() {
    // BUG搜索：零宽字符可能绕过安全检查
    let zero_width_strings = vec![
        "field\u{200B}name", // 零宽空格
        "field\u{200C}name", // 零宽非连接符
        "field\u{200D}name", // 零宽连接符
        "field\u{FEFF}name", // BOM
    ];

    for test_str in zero_width_strings {
        let mut filters = std::collections::HashMap::new();
        filters.insert(test_str.to_string(), json!("value"));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!("Zero-width characters accepted: {}", test_str);
        }
    }
}

// =========================================================================
// 逻辑错误和边界条件测试
// =========================================================================

#[test]
fn bug_hunt_empty_table_required_operations() {
    // BUG搜索：需要表名的操作是否正确检查空表名
    let operations_needing_table = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
    ];

    for operation in operations_needing_table {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: "".to_string(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "POTENTIAL BUG: {:?} accepted with empty table name",
                operation
            );
        }
    }
}

#[test]
fn bug_hunt_operations_without_table() {
    // BUG搜索：不需要表名的操作是否正确处理
    let operations_not_needing_table = vec![
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
        DsqpOperation::Metrics,
    ];

    for operation in operations_not_needing_table {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: "".to_string(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_err() {
            println!(
                "POTENTIAL BUG: {:?} rejected with empty table (should be allowed)",
                operation
            );
        }
    }
}

#[test]
fn bug_hunt_vector_search_requirements() {
    // BUG搜索：向量搜索是否检查必需字段
    let test_cases = vec![
        (None, Some(10), "no_vector"),
        (Some(vec![0.1, 0.2]), None, "no_top_k"),
        (None, None, "no_vector_no_top_k"),
    ];

    for (vector, top_k, case_name) in test_cases {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector,
            top_k,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "POTENTIAL BUG: VectorSearch accepted for case: {}",
                case_name
            );
        }
    }
}

#[test]
fn bug_hunt_aggregate_validation() {
    // BUG搜索：聚合操作是否验证必需字段
    let invalid_aggregates = vec![
        (None, "no_aggregate_spec"),
        (
            Some(types::AggregateSpec {
                aggregates: vec![],
                group_by: vec![],
                having: std::collections::HashMap::new(),
            }),
            "empty_aggregate_spec",
        ),
    ];

    for (aggregate_spec, case_name) in invalid_aggregates {
        let req = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "test".to_string(),
            aggregate: aggregate_spec,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!("POTENTIAL BUG: Aggregate accepted for case: {}", case_name);
        }
    }
}

// =========================================================================
// 序列化和反序列化问题
// =========================================================================

#[test]
fn bug_hunt_unknown_operation_deserialization() {
    // BUG搜索：未知操作的反序列化处理
    let unknown_ops = vec![
        r#"{"operation": "UnknownOperation", "table": "test"}"#,
        r#"{"operation": "", "table": "test"}"#,
        r#"{"operation": "SELECT", "table": "test"}"#, // 大小写敏感？
    ];

    for json_str in unknown_ops {
        let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);
        match result {
            Ok(req) => println!(
                "POTENTIAL BUG: Unknown operation deserialized: {:?} from: {}",
                req.operation, json_str
            ),
            Err(e) => println!("Unknown operation rejected: {}", e),
        }
    }
}

#[test]
fn bug_hunt_unknown_error_code_preservation() {
    // BUG搜索：未知错误码是否被正确保留
    let unknown_errors = vec![
        r#"{"status": "error", "error_code": "UNKNOWN_BUG_xyz", "error": "test"}"#,
        r#"{"status": "error", "error_code": "OldErrorCode", "error": "test"}"#,
    ];

    for json_str in unknown_errors {
        let result: Result<DsqpResponse, _> = serde_json::from_str(json_str);
        match result {
            Ok(resp) => match &resp.error_code {
                Some(DsqpErrorCode::Unknown(s)) => {
                    println!("Unknown error code preserved: {}", s);
                }
                Some(other) => {
                    println!("Unknown error code became: {:?}", other);
                }
                None => {
                    println!("POTENTIAL BUG: Unknown error code lost");
                }
            },
            Err(e) => println!("Unknown error code rejected: {}", e),
        }
    }
}

#[test]
fn bug_hunt_float_serialization_roundtrip() {
    // BUG搜索：特殊浮点值的序列化往返
    let special_floats = vec![
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "NegInfinity"),
        (f64::MAX, "Max"),
        (f64::MIN_POSITIVE, "MinPositive"),
    ];

    for (value, name) in special_floats {
        let mut filters = std::collections::HashMap::new();
        filters.insert("score".to_string(), json!(value));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let serialized = serde_json::to_string(&req).unwrap();
        let deserialized: DsqpRequest = serde_json::from_str(&serialized).unwrap();

        let original = req.filters.get("score").unwrap();
        let restored = deserialized.filters.get("score").unwrap();

        // 检查特殊值是否被正确保留
        match (original, restored) {
            (serde_json::Value::Number(_), serde_json::Value::Number(_)) => {
                println!("{} preserved as number: {} -> {}", name, original, restored);
            }
            (serde_json::Value::Number(_), _) => {
                println!(
                    "POTENTIAL BUG: {} changed from {} to {}",
                    name, original, restored
                );
            }
            _ => {}
        }
    }
}

// =========================================================================
// 并发和竞争条件模拟
// =========================================================================

#[test]
fn bug_hunt_concurrent_warnings_handling() {
    // BUG搜索：大量警告是否被正确处理
    let many_warnings: Vec<DsqpWarning> = (0..10_000)
        .map(|i| DsqpWarning {
            code: format!("WARNING_{}", i),
            message: format!("Warning message number {}", i),
            fields: None,
        })
        .collect();

    let response = DsqpResponse::ok_with_warnings(
        "select",
        "test",
        vec![],
        Some(10_000),
        many_warnings.clone(),
    );

    if response.warnings.len() != many_warnings.len() {
        println!(
            "POTENTIAL BUG: Warning count mismatch - expected {}, got {}",
            many_warnings.len(),
            response.warnings.len()
        );
    } else {
        println!("SAFE: All {} warnings preserved", response.warnings.len());
    }
}

#[test]
fn bug_hunt_very_long_error_messages() {
    // BUG搜索：超长错误消息是否被正确处理
    let very_long_message = "A".repeat(1_000_000); // 1MB错误消息

    let error = DsqpError {
        code: DsqpErrorCode::EngineError,
        message: very_long_message.clone(),
        detail: None,
        suggestion: Some(DsqpSuggestion {
            message: "retry".to_string(),
            corrected_query: None,
        }),
    };

    let response = DsqpResponse::err("operation", "table", error);

    match &response.error {
        Some(msg) if msg.len() == very_long_message.len() => {
            println!("SAFE: Long error message ({} chars) preserved", msg.len());
        }
        Some(msg) => {
            println!(
                "POTENTIAL BUG: Error message truncated - expected {}, got {}",
                very_long_message.len(),
                msg.len()
            );
        }
        None => {
            println!("POTENTIAL BUG: Error message lost");
        }
    }
}

// =========================================================================
// 内存压力测试
// =========================================================================

#[test]
fn bug_hunt_large_vector_memory() {
    // BUG搜索：大向量是否被正确限制
    let large_vector: Vec<f32> = (0..1_000_000).map(|i| (i as f32) / 1_000_000.0).collect();

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(large_vector),
        top_k: Some(100),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: 1M-element vector accepted - may cause memory issues");
    } else {
        println!("SAFE: Large vector rejected");
    }
}

#[test]
fn bug_hunt_deep_array_nesting() {
    // BUG搜索：深度数组嵌套
    let mut deep_array = json!([]);
    for _ in 0..100 {
        deep_array = json!([deep_array]);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: deep_array,
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!(
            "POTENTIAL BUG: Deep array nesting (100 levels) accepted - may cause stack overflow"
        );
    } else {
        println!("SAFE: Deep array nesting rejected");
    }
}

#[test]
fn bug_hunt_string_length_limits() {
    // BUG搜索：字符串长度限制
    let test_cases = vec![
        ("a".repeat(10), "10 chars"),
        ("a".repeat(1_000), "1K chars"),
        ("a".repeat(100_000), "100K chars"),
        ("a".repeat(1_000_000), "1M chars"),
    ];

    for (test_string, description) in test_cases {
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), json!(test_string));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("String length test ({}): {:?}", description, result.is_ok());
    }
}

// =========================================================================
// 边界值组合测试
// =========================================================================

#[test]
fn bug_hunt_pagination_boundary_combinations() {
    // BUG搜索：分页参数的各种组合边界
    let test_cases = vec![
        (0, 0, "zero_zero"),
        (0, 1, "zero_one"),
        (1, 0, "one_zero"),
        (u64::MAX, 0, "max_zero"),
        (0, u64::MAX, "zero_max"),
        (u64::MAX, u64::MAX, "max_max"),
        (u64::MAX / 2, u64::MAX / 2, "half_half"),
        (ABSOLUTE_MAX_LIMIT, ABSOLUTE_MAX_LIMIT, "absolute_max"),
    ];

    for (limit, offset, case_name) in test_cases {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            pagination: Some(types::Pagination { limit, offset }),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!(
            "Pagination {} (limit={}, offset={}): {:?}",
            case_name,
            limit,
            offset,
            result.is_ok()
        );
    }
}

#[test]
fn bug_hunt_ttl_boundary_values() {
    // BUG搜索：TTL边界值
    let ttl_boundaries = vec![0u64, 1u64, 60u64, 3600u64, 86400u64, 31536000u64, u64::MAX];

    for ttl in ttl_boundaries {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            ttl: Some(ttl),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("TTL value {}: {:?}", ttl, result.is_ok());
    }
}

#[test]
fn bug_hunt_score_threshold_boundary() {
    // BUG搜索：score_threshold边界值
    let boundary_scores = vec![
        -1000.0, -1.0, -0.001, 0.0, 0.001, 0.5, 0.999, 1.0, 1.001, 2.0, 1000.0,
    ];

    for score in boundary_scores {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(score),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if !(0.0..=1.0).contains(&score) {
            println!("Extreme score {}: {:?}", score, result.is_ok());
        }
    }
}

// =========================================================================
// 特殊场景和边界条件
// =========================================================================

#[test]
fn bug_hunt_unicode_normalization_issues() {
    // BUG搜索：Unicode规范化问题
    let unicode_variants = vec![
        ("café", "composed"),
        ("cafe\u{0301}", "decomposed"), // café = cafe + combining acute
        ("Ｔｅｓｔ", "fullwidth"),
        ("test", "normal"),
    ];

    for (test_str, variant_name) in unicode_variants {
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), json!(test_str));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Unicode variant ({}): {:?}", variant_name, result.is_ok());
    }
}

#[test]
fn bug_hunt_duplicate_reserved_fields() {
    // BUG搜索：保留字段名冲突
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: {
            let mut map = std::collections::HashMap::new();
            map.insert("via".to_string(), json!("value1"));
            map.insert("table".to_string(), json!("value2"));
            map.insert("operation".to_string(), json!("value3"));
            map
        },
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: Reserved field names in filters not checked");
    }
}

#[test]
fn bug_hunt_idempotency_key_special_chars() {
    // BUG搜索：幂等键中的特殊字符
    let special_keys = vec![
        ("normal_key", "normal"),
        ("key-with-dash", "dash"),
        ("key_with_underscore", "underscore"),
        ("key.with.dot", "dot"),
        ("key/with/slash", "slash"),
        ("key\\with\\backslash", "backslash"),
        ("key:with:colon", "colon"),
        ("key;with;semicolon", "semicolon"),
        ("key space", "space"),
        ("key\nwith\nnewline", "newline"),
        ("key\twith\ttab", "tab"),
        ("key🎉with🎉emoji", "emoji"),
    ];

    for (key, description) in special_keys {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            idempotency_key: Some(key.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Idempotency key ({}): {:?}", description, result.is_ok());
    }
}

// =========================================================================
// 数据完整性测试
// =========================================================================

#[test]
fn bug_hunt_response_consistency_check() {
    // BUG搜索：响应一致性检查
    let contradictory_cases = vec![
        (
            "success_with_error",
            DsqpResponse {
                status: "success".to_string(),
                error: Some("error occurred".to_string()),
                ..Default::default()
            },
        ),
        (
            "error_with_data",
            DsqpResponse {
                status: "error".to_string(),
                data: vec![{
                    let mut map = std::collections::HashMap::new();
                    map.insert("id".to_string(), json!(1));
                    map
                }],
                ..Default::default()
            },
        ),
        (
            "success_with_retryable_true",
            DsqpResponse {
                status: "success".to_string(),
                retryable: Some(true),
                ..Default::default()
            },
        ),
    ];

    for (case_name, response) in contradictory_cases {
        let serialized = serde_json::to_string(&response).unwrap();
        println!("Contradictory case ({}): {}", case_name, serialized);

        // 检查矛盾状态
        if response.status == "success" && response.error.is_some() {
            println!("POTENTIAL BUG: Success response with error field");
        }
        if response.status == "error" && !response.data.is_empty() {
            println!("POTENTIAL BUG: Error response with non-empty data");
        }
    }
}

#[test]
fn bug_hunt_aggregate_depth_complexity() {
    // BUG搜索：聚合操作深度和复杂度
    let complex_aggregate = types::AggregateSpec {
        aggregates: (0..1000)
            .map(|i| types::AggregateField {
                field: Some(format!("field_{}", i)),
                function: types::AggregateFunction::Sum,
                alias: Some(format!("alias_{}", i)),
            })
            .collect(),
        group_by: (0..100).map(|i| format!("group_{}", i)).collect(),
        having: std::collections::HashMap::new(),
    };

    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test".to_string(),
        aggregate: Some(complex_aggregate),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: Complex aggregate (1000 fields, 100 groups) accepted");
    }
}
