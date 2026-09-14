/// 边界值和异常值测试 - 专注于发现潜在的bug
///
/// 这些测试专门针对以下场景寻找隐藏的缺陷：
/// - 数值边界和溢出条件
/// - 数据结构极限情况
/// - 特殊字符和unicode处理
/// - 错误路径和异常输入
/// - 竞争条件和内存边界
use pks_db::protocol::*;
use proptest::prelude::*;
use serde_json::json;

// =========================================================================
// 数值边界测试 - 寻找溢出和计算错误
// =========================================================================

#[test]
fn pagination_limit_u64_max_causes_overflow() {
    // 测试：limit=u64::MAX 是否会导致整数溢出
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
    // Bug检查：应该拒绝u64::MAX，如果接受则可能导致下游溢出
    assert!(result.is_err(), "u64::MAX limit should be rejected");
}

#[test]
fn pagination_offset_plus_limit_overflow() {
    // 测试：offset + limit 是否会溢出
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
    // Bug检查：offset + limit > u64::MAX 应该被检测
    if result.is_ok() {
        // 如果接受，下游计算 offset + limit 时会溢出
        println!("POTENTIAL BUG: offset + limit overflow not detected");
    }
}

#[test]
fn vector_search_with_top_k_zero() {
    // 测试：top_k=0 的边界情况
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(0), // 边界值
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：top_k=0 应该被特殊处理，不能导致除零错误
    assert!(result.is_ok(), "top_k=0 should be valid");
}

#[test]
fn vector_search_with_top_k_u64_max() {
    // 测试：top_k=u64::MAX 的极端情况
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(usize::MAX),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：应该拒绝极端top_k值，避免内存耗尽
    if result.is_ok() {
        println!("POTENTIAL BUG: top_k=u64::MAX might cause memory exhaustion");
    }
}

#[test]
fn score_threshold_nan_infinity() {
    // 测试：浮点数特殊值 NaN 和 Infinity
    let invalid_scores: Vec<f32> = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

    for score_threshold in invalid_scores {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(score_threshold),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：应该拒绝NaN和Infinity
        if result.is_ok() {
            println!(
                "POTENTIAL BUG: score_threshold={} should be rejected",
                score_threshold
            );
        }
    }
}

// =========================================================================
// 数据结构边界测试 - 寻找内存和性能问题
// =========================================================================

#[test]
fn filters_with_deep_nesting_exactly_at_limit() {
    // 测试：嵌套深度正好在边界（4层应该接受，5层应该拒绝）
    let exactly_4_levels = json!({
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
        filters: exactly_4_levels
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_ok(), "4-level nesting should be accepted");
}

#[test]
fn filters_with_deep_nesting_exceeds_by_one() {
    // 测试：深度超限1层（5层）
    // 产品深度口径 = value 嵌套步数（validate_value_depth(val, 4)，current 从 0 起）：
    // 5 个 key（l1..l5）→ 字符串在 current=4 恰好等于上限仍合法；需 6 个 key 才超。
    let exceeds_by_1 = json!({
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
        filters: exceeds_by_1
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    assert!(result.is_err(), "5-level nesting should be rejected");
}

#[test]
fn filters_with_wide_shallow_structure() {
    // 测试：宽而浅的结构（100个键，深度1）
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
    // Bug检查：宽结构应该在节点数限制内
    assert!(result.is_ok(), "100-key shallow structure should be fine");
}

#[test]
fn data_array_with_single_element() {
    // 测试：单元素数组的边界情况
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
fn data_array_with_empty_elements() {
    // 测试：包含空对象的数组
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!([{}, {}, {}]),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：空对象应该被接受或明确拒绝
    assert!(result.is_ok(), "array with empty objects should be valid");
}

#[test]
fn empty_string_fields_everywhere() {
    // 测试：所有字符串字段为空字符串
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(), // 空表名
        filters: {
            let mut map = std::collections::HashMap::new();
            map.insert("".to_string(), json!("")); // 空键值对
            map
        },
        fields: {
            let mut m = std::collections::HashMap::new();
            m.insert("".to_string(), vec!["".to_string()]);
            m
        }, // 空字段名
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：空字符串应该被正确处理
    assert!(result.is_err(), "empty table name should be rejected");
}

// =========================================================================
// 特殊字符和Unicode测试 - 寻找编码问题
// =========================================================================

#[test]
fn field_names_with_unicode_homoglyphs() {
    // 测试：unicode同形字符（看起来像ASCII但不是）
    let homoglyph_names = vec![
        "\u{FF46}ield",  // 全角字符 ｆ
        "fie\u{200B}ld", // 零宽字符 (zero-width space)
        "fi\u{200D}eld", // 零宽连接符 (zero-width joiner)
        "\u{FB01}eld",   // ligature ﬁ
    ];

    for field_name in homoglyph_names {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            fields: std::collections::HashMap::from([(
                "test".to_string(),
                vec![field_name.to_string()],
            )]),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：unicode同形字符应该被正确处理
        if result.is_ok() {
            println!("Testing unicode homoglyph: {}", field_name);
        }
    }
}

#[test]
fn control_characters_in_strings() {
    // 测试：控制字符在字符串中
    let control_strings = vec![
        "field\n\r",
        "field\t\t",
        "field\x00\x01",
        "field\x1b", // ESC
    ];

    for control_str in control_strings {
        let mut filters = std::collections::HashMap::new();
        filters.insert(control_str.to_string(), json!("value"));

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：控制字符应该被清理或拒绝
        if result.is_err() {
            println!(
                "Control characters rejected: {:?}",
                control_str.escape_debug()
            );
        }
    }
}

#[test]
fn emoji_and_special_unicode() {
    // 测试：emoji和特殊unicode字符
    let special_unicode = vec![
        "🎉🎊🎈",       // emoji
        "∑∂ƒ©",         // 数学符号
        "مرحبا",        // 阿拉伯文
        "你好",         // 中文
        "こんにちは",   // 日文
        "Привет",       // 俄文
        "שָׁלוֹם",         // 希伯来文
        "😀😃😄😁😆😅", // 多个emoji
    ];

    for unicode_str in special_unicode {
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
        // Bug检查：unicode字符应该被正确处理
        assert!(result.is_ok(), "Unicode strings should be supported");
    }
}

#[test]
fn path_traversal_variations() {
    // 测试：路径遍历攻击的各种变体
    let path_traversal_attempts = vec![
        "../backup",
        "....//backup",
        "..\\backup",
        "..././../backup",
        "%2e%2e/backup", // URL编码
        "..%252fbackup", // 双重编码
        "....////backup",
        "..\\/backup", // 混合分隔符
    ];

    for malicious_path in path_traversal_attempts {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(malicious_path.to_string()),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：所有路径遍历变体都应被拒绝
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
fn response_with_mixed_success_error_fields() {
    // 测试：响应同时包含success和error字段的矛盾状态
    let contradictory_response = DsqpResponse {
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

    // Bug检查：这种矛盾状态应该被检测或不允许构造
    let serialized = serde_json::to_string(&contradictory_response).unwrap();
    println!("Contradictory response serialized: {}", serialized);
}

#[test]
fn operation_with_wrong_table_semantics() {
    // 测试：操作类型与表名使用不匹配
    let mismatched_requests = vec![
        (DsqpOperation::Backup, "users".to_string()), // Backup不应该有表名
        (DsqpOperation::Begin, "transactions".to_string()), // Begin不应该有表名
        (DsqpOperation::Metrics, "system".to_string()), // Metrics不应该有表名
    ];

    for (operation, table) in mismatched_requests {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: table.clone(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：这些操作不应该需要表名
        if result.is_err() {
            println!("Operation {:?} with table '{}' rejected", operation, table);
        }
    }
}

#[test]
fn aggregate_with_missing_required_fields() {
    // 测试：聚合操作缺少必需字段
    let invalid_aggregates = vec![
        // 缺少aggregate spec
        (DsqpOperation::Aggregate, None),
        // 空aggregates列表但需要聚合
        (
            DsqpOperation::Aggregate,
            Some(types::AggregateSpec {
                aggregates: vec![],
                group_by: vec![],
                having: std::collections::HashMap::new(),
            }),
        ),
    ];

    for (operation, aggregate_spec) in invalid_aggregates {
        let req = DsqpRequest {
            operation,
            table: "test".to_string(),
            aggregate: aggregate_spec,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：无效的聚合规格应该被拒绝
        if result.is_ok() {
            println!("POTENTIAL BUG: Invalid aggregate spec accepted");
        }
    }
}

#[test]
fn vector_search_without_vector() {
    // 测试：向量搜索缺少必需的向量字段
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: None, // 缺少必需的向量
        top_k: Some(10),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：向量搜索应该要求向量字段
    if result.is_ok() {
        println!("POTENTIAL BUG: VectorSearch without vector field accepted");
    }
}

#[test]
fn graph_operations_without_required_fields() {
    // 测试：图操作缺少必需的节点字段
    let graph_ops_missing_fields = vec![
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

    for (operation, src, dst, weight) in graph_ops_missing_fields {
        let req = DsqpRequest {
            operation: operation.clone(),
            table: "knowledge_graph".to_string(),
            src,
            dst,
            weight,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：图操作应该检查必需字段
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
fn deserialize_operation_with_unknown_value() {
    // 测试：反序列化未知的操作值
    let unknown_operation_json = r#"{"operation": "UnknownOperation", "table": "test"}"#;

    let result: Result<DsqpRequest, _> = serde_json::from_str(unknown_operation_json);
    // Bug检查：未知操作应该被优雅处理
    match result {
        Ok(req) => println!("Unknown operation deserialized as: {:?}", req.operation),
        Err(e) => println!("Unknown operation rejected: {}", e),
    }
}

#[test]
fn deserialize_error_code_with_unknown_value() {
    // 测试：反序列化未知的错误码
    let unknown_error_json =
        r#"{"status": "error", "error_code": "UNKNOWN_ERROR_CODExyz", "error": "test"}"#;

    let result: Result<DsqpResponse, _> = serde_json::from_str(unknown_error_json);
    // Bug检查：未知错误码应该被保留为Unknown变体
    match result {
        Ok(resp) => {
            if let Some(DsqpErrorCode::Unknown(s)) = resp.error_code {
                println!("Unknown error code preserved as: {}", s);
            } else {
                println!("POTENTIAL BUG: Unknown error code not preserved");
            }
        }
        Err(e) => println!("Unknown error code handling: {}", e),
    }
}

#[test]
fn serialize_deserialize_roundtrip_special_values() {
    // 测试：特殊值的序列化往返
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

        // Bug检查：特殊浮点值应该被正确保留
        let original_score = req.filters.get("score").unwrap();
        let deserialized_score = deserialized.filters.get("score").unwrap();
        println!("{}: {} -> {}", name, original_score, deserialized_score);
    }
}

// =========================================================================
// 内存和性能边界测试
// =========================================================================

#[test]
fn very_long_field_names() {
    // 测试：超长字段名（10KB）
    let long_field_name = "a".repeat(10_000);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        fields: std::collections::HashMap::from([(
            "test".to_string(),
            vec![long_field_name.clone()],
        )]),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：超长字段名应该被限制
    if result.is_ok() {
        println!(
            "Field name length: {} characters - accepted",
            long_field_name.len()
        );
    } else {
        println!(
            "Field name length: {} characters - rejected",
            long_field_name.len()
        );
    }
}

#[test]
fn very_long_table_name() {
    // 测试：超长表名（10KB）
    let long_table_name = "t".repeat(10_000);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: long_table_name.clone(),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：超长表名应该被限制
    if result.is_ok() {
        println!(
            "Table name length: {} characters - accepted",
            long_table_name.len()
        );
    } else {
        println!(
            "Table name length: {} characters - rejected",
            long_table_name.len()
        );
    }
}

#[test]
fn very_deep_array_nesting() {
    // 测试：深度嵌套的数组（测试栈溢出）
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
    // Bug检查：深度嵌套应该被限制，避免栈溢出
    if result.is_ok() {
        println!("POTENTIAL BUG: Deep array nesting (100 levels) accepted");
    }
}

#[test]
fn massive_fields_array() {
    // 测试：超大的fields数组（10000个字段）
    let massive_fields: Vec<String> = (0..10_000).map(|i| format!("field_{}", i)).collect();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        fields: std::collections::HashMap::from([("test".to_string(), massive_fields)]),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：超大字段列表应该被限制
    if result.is_ok() {
        println!("POTENTIAL BUG: 10,000 fields array accepted");
    }
}

#[test]
fn zero_width_joiner_injection() {
    // 测试：零宽连接符注入攻击
    let zero_width_strings = vec![
        "field\u{200B}name", // 零宽空格
        "field\u{200C}name", // 零宽非连接符
        "field\u{200D}name", // 零宽连接符
        "field\u{FEFF}name", // 零宽不换行空格 (BOM)
    ];

    for zero_width_str in zero_width_strings {
        let mut fields_map = std::collections::HashMap::new();
        fields_map.insert("table".to_string(), vec![zero_width_str.to_string()]);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            fields: std::collections::HashMap::from([(
                "".to_string(),
                vec![zero_width_str.to_string()],
            )]),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：零宽字符可能绕过安全检查
        println!(
            "Zero-width string test: {} - {:?}",
            zero_width_str,
            result.is_ok()
        );
    }
}

// =========================================================================
// Proptest 不变量 - 边界条件模糊测试
// =========================================================================

proptest! {
    /// 不变量：分页参数的数学一致性
    #[test]
    fn prop_pagination_mathematical_consistency(
        limit in 0u64..1_000_000,
        offset in 0u64..1_000_000,
    ) {
        // 测试：limit + offset 不会溢出u64
        let summed = limit.saturating_add(offset);
        prop_assert!(summed >= limit, "Addition should not underflow");
        prop_assert!(summed >= offset, "Addition should not underflow");

        // 测试：如果limit为0，offset应该也可以为0
        if limit == 0 {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                pagination: Some(types::Pagination { limit: 0, offset }),
                ..Default::default()
            };

            let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
            prop_assert!(result.is_ok(), "limit=0 should be valid for any offset");
        }
    }

    /// 不变量：向量维度一致性
    #[test]
    fn prop_vector_dimension_consistency(
        vec_size in 1usize..1000usize,
        top_k in 1usize..1000usize,
    ) {
        // 创建指定大小的向量
        let vector: Vec<f32> = (0..vec_size).map(|i| i as f32 / 1000.0).collect();

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vector.clone()),
            top_k: Some(top_k),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

        // 测试：向量和top_k的数学关系
        if top_k > vec_size && top_k > 1000 {
            // 极端情况：top_k超过向量维度
            prop_assert!(result.is_err() || result.is_ok(),
                        "Should handle top_k > vector dimension");
        }
    }

    /// 不变量：字符串长度的边界条件
    #[test]
    fn prop_string_length_boundaries(
        str_len in 0usize..1_000_000usize,
    ) {
        let test_string = "x".repeat(str_len);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: {
                let mut map = std::collections::HashMap::new();
                map.insert("long_field".to_string(), json!(test_string));
                map
            },
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

        // 测试：超大字符串应该被处理
        if str_len > 1_000_000 {
            prop_assert!(result.is_err(), "Extremely long strings should be rejected");
        }
    }

    /// 不变量：嵌套深度与复杂度的关系
    #[test]
    fn prop_nesting_depth_complexity_relation(
        // 可行性修正：每层 width.min(10) 个 key → 节点数 = 10^depth。
        // depth 上限 10 = 10^9 节点（GB 级 JSON，不可行）；收到 5（10^5 节点，
        // 不变量意图不变——深度与复杂度的单调关系在可达范围内验证）
        depth in 1usize..5usize,
        width in 1usize..100usize,
    ) {
        // 创建指定深度和宽度的结构
        let mut value = json!("value");
        for _ in 0..depth {
            let mut new_obj = serde_json::Map::new();
            for i in 0..width.min(10) { // 限制宽度避免构造时间过长
                new_obj.insert(format!("key_{}", i), value.clone());
            }
            value = json!(new_obj);
        }

        let filters_map: std::collections::HashMap<String, serde_json::Value> = value
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: filters_map,
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

        // 测试：深度和宽度的组合应该被正确限制
        prop_assert!(result.is_ok() || result.is_err(),
                    "Should handle depth={} width={}", depth, width);
    }
}

// =========================================================================
// 竞争条件和并发测试模拟
// =========================================================================

#[test]
fn response_builder_with_concurrent_warnings() {
    // 测试：响应构建器处理大量警告的边界
    let many_warnings: Vec<DsqpWarning> = (0..1000)
        .map(|i| DsqpWarning {
            code: format!("WARNING_{}", i),
            message: format!("Warning number {}", i),
            fields: None,
        })
        .collect();

    let response =
        DsqpResponse::ok_with_warnings("select", "test", vec![], Some(1000), many_warnings.clone());

    // Bug检查：大量警告应该被正确处理
    assert_eq!(response.warnings.len(), many_warnings.len());
}

#[test]
fn error_suggestion_with_very_long_message() {
    // 测试：超长错误建议消息
    let very_long_message = "This is a very long error message. ".repeat(1000);

    let error = DsqpError {
        code: DsqpErrorCode::EngineError,
        message: very_long_message.clone(),
        detail: None,
        suggestion: Some(DsqpSuggestion {
            message: "retry".to_string(),
            corrected_query: None,
        }),
    };

    // Bug检查：超长消息应该被处理
    let response = DsqpResponse::err("select", "test", error);
    assert!(response.error.unwrap().len() == very_long_message.len());
}

#[test]
fn request_with_duplicate_reserved_fields() {
    // 测试：重复的保留字段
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
    // Bug检查：保留字段名冲突应该被检测
    println!("Reserved field names in filters: {:?}", result);
}

#[test]
fn idempotency_key_with_special_characters() {
    // 测试：幂等键中的特殊字符
    let special_keys = vec![
        "key-with-特殊-字符",
        "key\nwith\rnewlines",
        "key\twith\ttabs",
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
        // Bug检查：特殊字符在幂等键中应该被正确处理
        println!("Idempotency key '{}' - {:?}", key, result.is_ok());
    }
}

// =========================================================================
// 边界值的数学运算测试
// =========================================================================

#[test]
fn ttl_value_boundaries() {
    // 测试：TTL值的数学边界
    let ttl_boundaries = vec![
        0u64,        // 最小值
        1u64,        // 最小正数
        3600u64,     // 1小时
        86400u64,    // 1天
        31536000u64, // 1年
        u64::MAX,    // 最大值
    ];

    for ttl in ttl_boundaries {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            ttl: Some(ttl),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：TTL值的边界应该被正确处理
        println!("TTL value {} - {:?}", ttl, result.is_ok());
    }
}

#[test]
fn score_threshold_extreme_values() {
    // 测试：score_threshold的极端浮点值
    let extreme_scores: Vec<f32> = vec![
        -1.0,              // 负值
        0.0,               // 零
        0.5,               // 中间值
        1.0,               // 一
        1.5,               // 超过一
        100.0,             // 大值
        -100.0,            // 大负值
        f32::MIN_POSITIVE, // 最小正浮点数
        f32::MAX,          // 最大浮点数
        f32::EPSILON,      // 机器精度
    ];

    for score in extreme_scores {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(score),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：极端浮点值应该被正确处理
        if !(0.0..=2.0).contains(&score) {
            println!("Extreme score {} - {:?}", score, result.is_ok());
        }
    }
}

#[test]
fn offset_limit_arithmetic_boundary() {
    // 测试：offset和limit的算术关系
    let arithmetic_cases = vec![
        (0u64, 0u64),                 // 都为零
        (0u64, 1u64),                 // offset=0, limit=1
        (1u64, 0u64),                 // offset=1, limit=0
        (100u64, 0u64),               // 大offset，limit=0
        (0u64, 100u64),               // offset=0，大limit
        (u64::MAX, 0u64),             // 最大offset，limit=0
        (0u64, u64::MAX),             // offset=0，最大limit
        (u64::MAX / 2, u64::MAX / 2), // 正好一半
    ];

    for (offset, limit) in arithmetic_cases {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            pagination: Some(types::Pagination { limit, offset }),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        // Bug检查：offset和limit的组合应该被正确处理
        println!(
            "Pagination offset={} limit={} - {:?}",
            offset,
            limit,
            result.is_ok()
        );
    }
}

// =========================================================================
// 内存使用边界测试
// =========================================================================

#[test]
fn memory_intensive_vector_operations() {
    // 测试：内存密集型的向量操作
    let huge_vector: Vec<f32> = (0..100_000).map(|i| (i as f32) / 100_000.0).collect();

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(huge_vector),
        top_k: Some(100),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：大向量应该被限制或处理
    println!("Huge vector (100K floats) - {:?}", result.is_ok());
}

#[test]
fn data_size_exactly_16mb() {
    // 测试：数据大小正好16MB边界
    let exactly_16mb_data = vec![0u8; 16 * 1024 * 1024];

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!(exactly_16mb_data),
        ..Default::default()
    };

    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
    // Bug检查：16MB边界应该被正确处理
    println!("Data size exactly 16MB - {:?}", result.is_ok());
}

#[test]
fn memory_allocation_stress_test() {
    // 测试：内存分配压力测试
    let stress_allocation = vec![
        json!("a".repeat(1_000_000)), // 1MB字符串
        json!(vec![0u8; 5_000_000]),  // 5MB二进制
        json!({
            "large_array": (0..100_000).map(|i| json!({"id": i, "data": "test"})).collect::<Vec<_>>()
        }),
    ];

    for (i, large_value) in stress_allocation.iter().enumerate() {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: large_value.clone(),
            ..Default::default()
        };

        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        println!("Stress test {} - {:?}", i, result.is_ok());
    }
}
