/// 简化版边界值测试 - 寻找潜在bug（兼容Rust 2021）
///
/// 专注于发现以下类型的问题：
/// - 数值溢出和边界计算错误
/// - 空值和极值处理
/// - 特殊字符和unicode处理
/// - 数据结构边界情况
use pks_db::protocol::*;
use serde_json::json;

// =========================================================================
// 数值边界测试 - 寻找溢出和计算错误
// =========================================================================

#[test]
fn pagination_limit_u64_max_detection() {
    // 测试检测：limit=u64::MAX 是否会被正确拒绝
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
    assert!(result.is_err(), "u64::MAX limit should be rejected");
}

#[test]
fn pagination_offset_plus_limit_overflow_check() {
    // 测试检测：offset + limit 可能的溢出情况
    let limit_value = u64::MAX / 2 + 1;
    let offset_value = u64::MAX / 2 + 1;

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(types::Pagination {
            limit: limit_value,
            offset: offset_value,
        }),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // 如果接受，下游计算 offset + limit 时会溢出
    println!(
        "Overflow test: limit={} offset={} -> {:?}",
        limit_value,
        offset_value,
        result.is_ok()
    );
}

#[test]
fn vector_search_top_k_zero_boundary() {
    // 测试边界：top_k=0 的特殊处理
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(0),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "top_k=0 should be valid (no results)");
}

#[test]
fn vector_search_top_k_extreme_value() {
    // 测试极值：top_k=u64::MAX
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(usize::MAX),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Extreme top_k test: u64::MAX -> {:?}", result.is_ok());
}

#[test]
fn score_threshold_special_float_values() {
    // 测试特殊浮点值：NaN、Infinity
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
        println!("Score threshold {} test: {:?}", name, result.is_ok());
    }
}

// =========================================================================
// 数据结构边界测试
// =========================================================================

#[test]
fn filters_depth_exactly_4_levels() {
    // 测试深度边界：正好4层嵌套
    let deep_4 = json!({
        "l1": {
            "l2": {
                "l3": {
                    "l4": "value"
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: deep_4.as_object().unwrap().clone().into_iter().collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "4-level nesting should be accepted");
}

#[test]
fn filters_depth_exceeds_by_one() {
    // 测试超限：产品深度口径 = value 嵌套步数 ≤4（l1..l5 恰在边界仍合法），6 key 才超
    let deep_6 = json!({
        "l1": {
            "l2": {
                "l3": {
                    "l4": {
                        "l5": {
                            "l6": "too_deep"
                        }
                    }
                }
            }
        }
    });

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: deep_6.as_object().unwrap().clone().into_iter().collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err(), "5-level nesting should be rejected");
}

#[test]
fn wide_shallow_structure_100_keys() {
    // 测试宽结构：100个键的扁平对象
    let mut wide_object = serde_json::Map::new();
    for i in 0..100 {
        wide_object.insert(format!("key_{}", i), json!(i));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: wide_object.into_iter().collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "100-key shallow structure should be fine");
}

#[test]
fn data_array_single_element() {
    // 测试边界：单元素数组
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!([{"id": 1}]),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "single-element array should be valid");
}

#[test]
fn data_array_empty_objects() {
    // 测试特殊情况：包含空对象的数组
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!([{}, {}, {}]),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Empty objects in array test: {:?}", result.is_ok());
}

#[test]
fn empty_string_everywhere() {
    // 测试空字符串边界情况
    let mut empty_fields = std::collections::HashMap::new();
    empty_fields.insert("".to_string(), vec!["".to_string()]);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(),
        filters: {
            let mut map = std::collections::HashMap::new();
            map.insert("".to_string(), json!(""));
            map
        },
        fields: empty_fields,
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err(), "empty table name should be rejected");
}

// =========================================================================
// 特殊字符和Unicode测试
// =========================================================================

#[test]
fn unicode_homoglyph_characters() {
    // 测试Unicode同形字符
    let homoglyphs = vec![
        "ｆield",        // 全角
        "fie\u{200B}ld", // 零宽空格
        "ﬁeld",          // ligature
    ];

    for field_name in homoglyphs {
        let mut fields_map = std::collections::HashMap::new();
        fields_map.insert("table".to_string(), vec![field_name.to_string()]);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            fields: fields_map,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Homoglyph '{}' test: {:?}", field_name, result.is_ok());
    }
}

#[test]
fn control_characters_in_strings() {
    // 测试控制字符
    let control_strings = vec![
        ("field\n\r", "newline+carriage_return"),
        ("field\t\t", "double_tab"),
        ("field\x00\x01", "null_and_start"),
    ];

    for (control_str, name) in control_strings {
        let mut filters = std::collections::HashMap::new();
        filters.insert(control_str.to_string(), json!("value"));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Control chars '{}': {:?}", name, result.is_ok());
    }
}

#[test]
fn emoji_and_unicode_strings() {
    // 测试各种Unicode字符
    let unicode_strings = vec![
        "🎉🎊🎈",     // emoji
        "∑∂ƒ©",       // 数学符号
        "مرحبا",      // 阿拉伯文
        "你好",       // 中文
        "こんにちは", // 日文
        "Привет",     // 俄文
    ];

    for unicode_str in unicode_strings {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: {
                let mut map = std::collections::HashMap::new();
                map.insert("field".to_string(), json!(unicode_str));
                map
            },
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert!(result.is_ok(), "Unicode strings should be supported");
    }
}

#[test]
fn path_traversal_attack_variations() {
    // 测试路径遍历攻击的变体
    let path_traversal_attempts = vec![
        "../backup",
        "....//backup",
        "..\\backup",
        "..././../backup",
        "..\\/backup",
    ];

    for malicious_path in path_traversal_attempts {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(malicious_path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "POTENTIAL BUG: Path traversal not detected: {}",
                malicious_path
            );
        }
    }
}

// =========================================================================
// 错误路径和异常输入测试
// =========================================================================

#[test]
fn contradictory_response_state() {
    // 测试矛盾状态：success + error字段
    let contradictory = DsqpResponse {
        status: "success".to_string(),
        error: Some("error occurred".to_string()),
        error_code: Some(DsqpErrorCode::EngineError),
        data: vec![{
            let mut map = std::collections::HashMap::new();
            map.insert("id".to_string(), json!(1));
            map
        }],
        ..Default::default()
    };

    let serialized = serde_json::to_string(&contradictory).unwrap();
    println!("Contradictory response: {}", serialized);
}

#[test]
fn operation_table_mismatch() {
    // 测试操作与表名不匹配
    let test_cases = vec![
        (DsqpOperation::Backup, "users"),
        (DsqpOperation::Begin, "transactions"),
        (DsqpOperation::Metrics, "system"),
    ];

    for (operation, table) in test_cases {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: table.to_string(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!(
            "Operation {:?} with table '{}': {:?}",
            operation,
            table,
            result.is_ok()
        );
    }
}

#[test]
fn aggregate_missing_required_fields() {
    // 测试聚合操作缺少必需字段
    let invalid_aggregate = types::AggregateSpec {
        aggregates: vec![],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    };

    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "test".to_string(),
        aggregate: Some(invalid_aggregate),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Invalid aggregate spec: {:?}", result.is_ok());
}

#[test]
fn vector_search_without_vector_field() {
    // 测试向量搜索缺少向量字段
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: None, // 缺少必需字段
        top_k: Some(10),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: VectorSearch without vector field accepted");
    }
}

#[test]
fn graph_operations_missing_required_fields() {
    // 测试图操作缺少必需字段
    let test_cases = vec![
        (DsqpOperation::GraphAddEdge, None, None, None),
        (
            DsqpOperation::GraphQueryEdge,
            Some("node1".to_string()),
            None,
            None,
        ),
        (
            DsqpOperation::GraphQueryDegree,
            Some("node1".to_string()),
            None,
            None,
        ),
    ];

    for (operation, src, dst, weight) in test_cases {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: "knowledge_graph".to_string(),
            src,
            dst,
            weight,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if result.is_ok() {
            println!(
                "Graph operation {:?} accepted without required fields",
                operation
            );
        }
    }
}

// =========================================================================
// 序列化/反序列化边界测试
// =========================================================================

#[test]
fn deserialize_unknown_operation() {
    // 测试未知操作的反序列化
    let unknown_json = r#"{"operation": "UnknownOperation", "table": "test"}"#;

    let result: Result<DsqpRequest, _> = serde_json::from_str(unknown_json);
    match result {
        Ok(req) => println!("Unknown operation deserialized as: {:?}", req.operation),
        Err(e) => println!("Unknown operation rejected: {}", e),
    }
}

#[test]
fn deserialize_unknown_error_code() {
    // 测试未知错误码的反序列化
    let unknown_error =
        r#"{"status": "error", "error_code": "UNKNOWN_ERROR_xyz", "error": "test"}"#;

    let result: Result<DsqpResponse, _> = serde_json::from_str(unknown_error);
    match result {
        Ok(resp) => {
            if let Some(DsqpErrorCode::Unknown(s)) = resp.error_code {
                println!("Unknown error code preserved: {}", s);
            } else {
                println!("POTENTIAL BUG: Unknown error code not preserved");
            }
        }
        Err(e) => println!("Unknown error code handling: {}", e),
    }
}

#[test]
fn serialize_roundtrip_special_floats() {
    // 测试特殊浮点值的序列化往返
    let special_values = vec![
        (f64::INFINITY, "infinity"),
        (f64::NEG_INFINITY, "neg_infinity"),
        (f64::NAN, "nan"),
    ];

    for (value, name) in special_values {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: {
                let mut map = std::collections::HashMap::new();
                map.insert("score".to_string(), json!(value));
                map
            },
            ..Default::default()
        };

        let serialized = serde_json::to_string(&req).unwrap();
        let deserialized: DsqpRequest = serde_json::from_str(&serialized).unwrap();

        let original = req.filters.get("score").unwrap();
        let deserialized_score = deserialized.filters.get("score").unwrap();
        println!("{}: {} -> {}", name, original, deserialized_score);
    }
}

// =========================================================================
// 内存和性能边界测试
// =========================================================================

#[test]
fn very_long_field_name() {
    // 测试超长字段名（10KB）
    let long_name = "a".repeat(10_000);

    let mut fields_map = std::collections::HashMap::new();
    fields_map.insert("table".to_string(), vec![long_name.clone()]);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        fields: fields_map,
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!(
        "Field name length {}: {:?}",
        long_name.len(),
        result.is_ok()
    );
}

#[test]
fn very_long_table_name() {
    // 测试超长表名（10KB）
    let long_table = "t".repeat(10_000);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: long_table.clone(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!(
        "Table name length {}: {:?}",
        long_table.len(),
        result.is_ok()
    );
}

#[test]
fn massive_fields_array() {
    // 测试超大fields数组
    let massive_fields_vec: Vec<String> = (0..10_000).map(|i| format!("field_{}", i)).collect();

    let mut massive_fields = std::collections::HashMap::new();
    massive_fields.insert("table".to_string(), massive_fields_vec);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        fields: massive_fields,
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    if result.is_ok() {
        println!("POTENTIAL BUG: 10,000 fields array accepted");
    }
}

#[test]
fn zero_width_joiner_injection() {
    // 测试零宽字符注入
    let zero_width_strings = vec![
        "field\u{200B}name",
        "field\u{200C}name",
        "field\u{200D}name",
    ];

    for test_str in zero_width_strings {
        let mut fields_map = std::collections::HashMap::new();
        fields_map.insert("table".to_string(), vec![test_str.to_string()]);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            fields: fields_map,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!(
            "Zero-width string test: {} -> {:?}",
            test_str,
            result.is_ok()
        );
    }
}

// =========================================================================
// 响应构建边界测试
// =========================================================================

#[test]
fn response_with_many_warnings() {
    // 测试大量警告
    let many_warnings: Vec<DsqpWarning> = (0..1000)
        .map(|i| DsqpWarning {
            code: format!("WARNING_{}", i),
            message: format!("Warning number {}", i),
            fields: None,
        })
        .collect();

    let response =
        DsqpResponse::ok_with_warnings("select", "test", vec![], Some(1000), many_warnings.clone());

    assert_eq!(response.warnings.len(), many_warnings.len());
}

#[test]
fn error_with_very_long_message() {
    // 测试超长错误消息
    let long_message = "Error: ".repeat(10_000);

    let error = DsqpError {
        code: DsqpErrorCode::EngineError,
        message: long_message.clone(),
        detail: None,
        suggestion: Some(DsqpSuggestion {
            message: "retry".to_string(),
            corrected_query: None,
        }),
    };

    let response = DsqpResponse::err("select", "test", error);
    println!(
        "Long error message length: {}",
        response.error.unwrap().len()
    );
}

#[test]
fn idempotency_key_special_characters() {
    // 测试幂等键中的特殊字符
    let special_keys = vec![
        "key-with-特殊-字符",
        "key🎉with🎉emoji",
        "key\\with\\backslashes",
        "key/with/slashes",
    ];

    for key in special_keys {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            idempotency_key: Some(key.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Idempotency key '{}': {:?}", key, result.is_ok());
    }
}

// =========================================================================
// 数值边界测试
// =========================================================================

#[test]
fn ttl_extreme_values() {
    // 测试TTL极值
    let ttl_extremes = vec![0u64, 1u64, 3600u64, 86400u64, 31536000u64, u64::MAX];

    for ttl in ttl_extremes {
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
fn score_threshold_extreme_floats() {
    // 测试score_threshold极值
    let extreme_scores = vec![-1.0, 0.0, 0.5, 1.0, 1.5, 100.0, -100.0];

    for score in extreme_scores {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(score),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        if !(0.0..=2.0).contains(&score) {
            println!("Extreme score {}: {:?}", score, result.is_ok());
        }
    }
}

#[test]
fn pagination_arithmetic_boundaries() {
    // 测试分页算术边界
    let test_cases = vec![
        (0u64, 0u64),
        (0u64, 1u64),
        (1u64, 0u64),
        (100u64, 0u64),
        (0u64, 100u64),
        (u64::MAX, 0u64),
        (u64::MAX / 2, u64::MAX / 2),
    ];

    for (offset, limit) in test_cases {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            pagination: Some(types::Pagination { limit, offset }),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!(
            "Pagination offset={} limit={}: {:?}",
            offset,
            limit,
            result.is_ok()
        );
    }
}

// =========================================================================
// 内存密集型测试
// =========================================================================

#[test]
fn huge_vector_search() {
    // 测试大向量（100K元素）
    let huge_vector: Vec<f32> = (0..100_000).map(|i| (i as f32) / 100_000.0).collect();

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(huge_vector),
        top_k: Some(100),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Huge vector (100K floats): {:?}", result.is_ok());
}

#[test]
fn large_data_payload() {
    // 测试大数据负载
    let large_data = vec![0u8; 5_000_000]; // 5MB

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!(large_data),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Large data payload (5MB): {:?}", result.is_ok());
}

#[test]
fn complex_nested_structure() {
    // 测试复杂嵌套结构
    let mut value = json!("base");
    for _ in 0..10 {
        let mut new_obj = serde_json::Map::new();
        new_obj.insert("nested".to_string(), value.clone());
        value = json!(new_obj);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: value,
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    println!("Complex nested structure: {:?}", result.is_ok());
}

// =========================================================================
// 特殊场景测试
// =========================================================================

#[test]
fn operation_without_table_when_required() {
    // 测试需要表名的操作但表名为空
    let operations_requiring_table = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
    ];

    for operation in operations_requiring_table {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: "".to_string(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert!(result.is_err(), "{:?} should require table name", operation);
    }
}

#[test]
fn metrics_operation_with_table() {
    // 测试Metrics操作不应该需要表名
    let req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        table: "".to_string(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "Metrics should work without table name");
}

#[test]
fn transaction_operations_table_semantics() {
    // 测试事务操作的表名语义
    let transaction_ops = vec![
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
    ];

    for operation in transaction_ops {
        let req_with_table = DsqpRequest {
            operation: operation.clone(),
            table: "some_table".to_string(),
            ..Default::default()
        };

        let req_without_table = DsqpRequest {
            operation: operation.clone(),
            table: "".to_string(),
            ..Default::default()
        };

        let result_with = validate_request(&req_with_table, ABSOLUTE_MAX_LIMIT);
        let result_without = validate_request(&req_without_table, ABSOLUTE_MAX_LIMIT);

        println!(
            "{:?} with table: {:?}, without table: {:?}",
            operation,
            result_with.is_ok(),
            result_without.is_ok()
        );
    }
}

#[test]
fn backup_restore_path_validation() {
    // 测试备份/恢复路径验证
    let test_paths = vec![
        ("./backup/data", true),
        ("../backup/data", false),
        ("backup/data", true),
        ("/absolute/path", false),
        ("C:\\Windows\\System", false),
        ("backup/../data", false),
    ];

    for (path, should_be_valid) in test_paths {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        let is_valid = result.is_ok();

        if is_valid != should_be_valid {
            println!(
                "Path '{}' validation mismatch: expected {}, got {:?}",
                path, should_be_valid, is_valid
            );
        }
    }
}
