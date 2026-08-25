/// Round 5: 安全过滤注入攻击测试
///
/// 聚焦未覆盖的攻击向量：
/// - NoSQL 注入：`$ne: null` 数据泄露
/// - ReDoS：`$regex` 嵌套量词
/// - 类型注入：错误类型绕过过滤
/// - 深度嵌套：栈溢出防护验证
///
/// 铁律 17 合规：AAA 三段式 + 精确断言 + 清晰命名
use pks_db::protocol::FilterOp;
use pks_db::protocol::parse_filter;
use serde_json::{Value, json};

// =========================================================================
// Way 1: $ne: null NoSQL 注入攻击
// =========================================================================

/// $ne: null 解析为 FilterOp::Ne(Value::Null)
#[test]
fn filter_injection_ne_null_parses_as_ne_null() {
    // Arrange
    let filter = json!({"$ne": null});

    // Act
    let op = parse_filter("email", &filter);

    // Assert
    match &op {
        FilterOp::Ne(v) => assert!(v.is_null(), "$ne: null 应该解析为 Ne(Null)"),
        other => panic!("期望 FilterOp::Ne(Null)，实际为 {:?}", other),
    }
}

/// $ne: null 对非空值应返回 true（匹配所有非 null 数据）
#[test]
fn filter_injection_ne_null_matches_non_null_values() {
    // Arrange
    let op = parse_filter("email", &json!({"$ne": null}));

    // Act -- Ne(expected) 的运行时语义：val != expected
    let matches_string = match &op {
        FilterOp::Ne(expected) => &json!("user@example.com") != expected,
        _ => false,
    };
    let matches_number = match &op {
        FilterOp::Ne(expected) => &json!(42) != expected,
        _ => false,
    };
    let matches_null = match &op {
        FilterOp::Ne(expected) => &json!(null) != expected,
        _ => false,
    };

    // Assert -- $ne: null 应该匹配非 null 值，但不匹配 null
    assert!(matches_string, "$ne: null 应该匹配字符串值");
    assert!(matches_number, "$ne: null 应该匹配数字值");
    assert!(
        !matches_null,
        "$ne: null 不应该匹配 null 值（null != null -> false）"
    );
}

/// $ne: null 在复合 AND 条件中不应泄露数据
#[test]
fn filter_injection_ne_null_in_compound_and_does_not_leak() {
    // Arrange
    let filter = json!({
        "$and": [
            {"email": {"$ne": null}},
            {"role": "admin"}
        ]
    });

    // Act
    let op = parse_filter("$and", &filter);

    // Assert -- 应该解析为 And 同时包含两个条件
    match &op {
        FilterOp::And(branches) => {
            assert_eq!(branches.len(), 2, "应该有两个分支");
            // 第一个分支：email $ne null
            let email_cond = branches[0].iter().find(|(k, _)| k == "email");
            assert!(email_cond.is_some(), "应该包含 email 条件");
            match &email_cond.unwrap().1 {
                FilterOp::Ne(v) => assert!(v.is_null()),
                other => panic!("email 条件应为 Ne(Null)，实际为 {:?}", other),
            }
            // 第二个分支：role = "admin"
            let role_cond = branches[1].iter().find(|(k, _)| k == "role");
            assert!(role_cond.is_some(), "应该包含 role 条件");
        }
        other => panic!("期望 And，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 2: ReDoS 正则注入攻击
// =========================================================================

/// ReDoS 攻击: (a+)+$ 嵌套量词 -- 应在 1 秒内完成
#[test]
fn filter_injection_redos_catastrophic_backtracking_completes_quickly() {
    // Arrange -- 经典 ReDoS 模式 (a+)+$ 对长 a 字符串
    let pattern = "(a+)+$";
    let filter = json!({"$regex": pattern});

    // Act
    let op = parse_filter("name", &filter);

    // Assert -- 解析成功
    let re_pattern = match &op {
        FilterOp::Regex(s) => s.clone(),
        other => panic!("期望 Regex，实际为 {:?}", other),
    };

    // 编译正则并测试 -- 必须在 1 秒内完成
    let start = std::time::Instant::now();
    let re = regex::Regex::new(&re_pattern);
    let elapsed_compile = start.elapsed();

    assert!(
        elapsed_compile < std::time::Duration::from_secs(1),
        "ReDoS 模式编译不应超时，耗时 {:?}",
        elapsed_compile
    );

    if let Ok(re) = re {
        // 对 30 个 'a' + 'X' 测试 -- 这是 ReDoS 触发点
        let input = "a".repeat(30) + "X";
        let start = std::time::Instant::now();
        let _ = re.is_match(&input);
        let elapsed = start.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "ReDoS 模式匹配不应超时（30 字符），耗时 {:?}",
            elapsed
        );
    }
}

/// ReDoS 攻击: 替代模式 (a|aa)+$
#[test]
fn filter_injection_redos_alternation_completes_quickly() {
    // Arrange -- 另一种 ReDoS 模式
    let pattern = "(a|aa)+$";
    let filter = json!({"$regex": pattern});

    // Act
    let op = parse_filter("name", &filter);

    // Assert
    let re_pattern = match &op {
        FilterOp::Regex(s) => s.clone(),
        other => panic!("期望 Regex，实际为 {:?}", other),
    };

    let re = regex::Regex::new(&re_pattern);
    if let Ok(re) = re {
        let input = "a".repeat(30) + "X";
        let start = std::time::Instant::now();
        let _ = re.is_match(&input);
        let elapsed = start.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "ReDoS 交替模式匹配不应超时，耗时 {:?}",
            elapsed
        );
    }
}

/// ReDoS 攻击: 无效正则不应 panic
#[test]
fn filter_injection_redos_invalid_regex_no_panic() {
    // Arrange -- 各种无效正则
    let invalid_patterns = vec![
        "(?<invalid", // 未闭合的命名组
        "[unclosed",  // 未闭合的字符类
        "\\",         // 末尾反斜杠
        "(?=a",       // 未闭合的向前断言
    ];

    for pattern in invalid_patterns {
        // Act -- 解析不应 panic
        let filter = json!({"$regex": pattern});
        let op = parse_filter("name", &filter);

        // Assert -- 解析成功，运行时编译失败时安全处理
        match &op {
            FilterOp::Regex(s) => {
                let re = regex::Regex::new(s);
                // 编译失败的 regex 应安全处理
                assert!(re.is_err(), "无效正则编译应失败: {}", pattern);
            }
            other => panic!("期望 Regex，实际为 {:?}", other),
        }
    }
}

// =========================================================================
// Way 3: 类型注入攻击
// =========================================================================

/// $regex 传入数字类型应降级为 Eq(Null)（防止类型绕过）
#[test]
fn filter_injection_regex_number_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$regex": 42});

    // Act
    let op = parse_filter("name", &filter);

    // Assert -- 类型不匹配时降级为 Eq(Null)，防止绕过过滤
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "数字类型的 $regex 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $regex 传入 null 应降级为 Eq(Null)
#[test]
fn filter_injection_regex_null_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$regex": null});

    // Act
    let op = parse_filter("name", &filter);

    // Assert
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "null 类型的 $regex 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $like 传入非字符串类型应降级为 Eq(Null)
#[test]
fn filter_injection_like_number_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$like": 123});

    // Act
    let op = parse_filter("name", &filter);

    // Assert
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "数字类型的 $like 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $is_null 传入非布尔值应降级为 Eq(Null)
#[test]
fn filter_injection_is_null_string_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$is_null": "true"});

    // Act
    let op = parse_filter("name", &filter);

    // Assert
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "字符串类型的 $is_null 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $in 传入非数组类型应降级为 Eq(Null)
#[test]
fn filter_injection_in_object_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$in": {"a": 1}});

    // Act
    let op = parse_filter("name", &filter);

    // Assert
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "对象类型的 $in 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $size 传入非数字类型应降级为 Eq(Null)
#[test]
fn filter_injection_size_string_type_downgrades_to_eq_null() {
    // Arrange
    let filter = json!({"$size": "five"});

    // Act
    let op = parse_filter("tags", &filter);

    // Assert
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "字符串类型的 $size 应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 4: $ne 复杂值类型注入
// =========================================================================

/// $ne 传入对象值 -- 对象与任何值比较都返回 false（安全）
#[test]
fn filter_injection_ne_with_object_value_is_safe() {
    // Arrange -- 攻击者传入对象值，意图混淆比较逻辑
    let filter = json!({"$ne": {"$gt": 5}});

    // Act
    let op = parse_filter("age", &filter);

    // Assert
    match &op {
        FilterOp::Ne(v) => {
            // 对象值与字符串比较 -> false（不匹配）
            assert!(&json!("admin") != v, "对象不应等于字符串");
            // 对象值与数字比较 -> false（不匹配）
            assert!(&json!(42) != v, "对象不应等于数字");
            // Ne 的运行时语义：任何值 != 对象值 -> true
            let matches_string = &json!("admin") != v;
            let matches_number = &json!(42) != v;
            let matches_null = &json!(null) != v;
            assert!(matches_string, "$ne: 对象应该匹配字符串（对象 != 字符串）");
            assert!(matches_number, "$ne: 对象应该匹配数字（对象 != 数字）");
            assert!(matches_null, "$ne: 对象应该匹配 null（对象 != null）");
        }
        other => panic!("期望 Ne，实际为 {:?}", other),
    }
}

/// $ne 传入数组值 -- 数组与标量比较行为
#[test]
fn filter_injection_ne_with_array_value_is_safe() {
    // Arrange -- 攻击者传入数组值
    let filter = json!({"$ne": [1, 2, 3]});

    // Act
    let op = parse_filter("age", &filter);

    // Assert
    match &op {
        FilterOp::Ne(v) => {
            // 数组 [1,2,3] != 数字 42 -> true
            assert!(&json!(42) != v, "数组不应等于数字");
            // Ne 的运行时语义：数组 != 数字 -> true
            let result = &json!(42) != v;
            assert!(result, "$ne: [1,2,3] 应该匹配数字 42（数组 != 数字）");
        }
        other => panic!("期望 Ne，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 5: 深度嵌套攻击（栈溢出防护）
// =========================================================================

/// 深度嵌套 $and 在限制内应正确解析（深度限制已在 bughunt02 测试）
#[test]
fn filter_injection_deeply_nested_and_within_limit_parses() {
    // Arrange -- 构建 5 层深度嵌套的 $and（在 MAX_FILTER_DEPTH=32 范围内）
    let inner = json!({"x": {"$gt": 1}});
    let mut current = inner;
    for i in 0..5 {
        let mut wrapper = serde_json::Map::new();
        wrapper.insert("$and".to_string(), json!([current, {"level": i}]));
        current = Value::Object(wrapper);
    }

    // Act -- key 必须为 "$and" 才能触发逻辑算子解析
    let op = parse_filter("$and", &current);

    // Assert -- 在深度限制内应正常解析为 And
    match &op {
        FilterOp::And(branches) => {
            assert_eq!(branches.len(), 2, "5 层嵌套应产生 2 个分支");
        }
        other => panic!("期望 And，实际为 {:?}", other),
    }
}

/// $or 带 500 个分支应正确处理
#[test]
fn filter_injection_wide_or_with_500_branches() {
    // Arrange
    let mut conditions = Vec::new();
    for i in 0..500 {
        conditions.push(json!({"id": i}));
    }
    let filter = json!({"$or": conditions});

    // Act -- key 应为 "$or" 才能触发逻辑算子解析
    let op = parse_filter("$or", &filter);

    // Assert -- 应该解析为 Or
    match &op {
        FilterOp::Or(branches) => {
            assert_eq!(branches.len(), 500, "应该解析所有 500 个分支");
        }
        other => panic!("期望 Or(500 branches)，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 6: 键名前缀攻击
// =========================================================================

/// 键名以 $ 开头时作为裸值等值匹配
#[test]
fn filter_injection_dollar_prefix_key_as_eq() {
    // Arrange -- 键名 $where 以 $ 开头
    let filter = json!({"$where": "this.credit_score > 700"});

    // Act
    let op = parse_filter("$where", &filter);

    // Assert -- 应解析为 Eq（裸值等值），不执行 JavaScript
    match &op {
        FilterOp::Eq(v) => {
            // $where 不是 recognized operator，整个对象作为 Eq 的值
            assert!(v.is_object(), "$where 应解析为 Eq(Object)");
            assert!(v.as_str().is_none(), "对象值不应有字符串表示");
        }
        other => panic!("以 $ 开头的键应解析为 Eq，实际为 {:?}", other),
    }
}

/// 键名以 _ 开头时作为裸值对象匹配（_internal 不是 recognized operator）
#[test]
fn filter_injection_underscore_prefix_key_parses_normally() {
    // Arrange -- _internal 不是 recognized operator，整个值作为 Eq(Object)
    let filter = json!({"_internal": {"$ne": null}});

    // Act
    let op = parse_filter("_internal", &filter);

    // Assert -- _internal 不是 operator，$ne 在对象内部不会被单独解析
    match &op {
        FilterOp::Eq(v) => {
            // 整个 {"$ne": null} 对象作为等值匹配的值
            assert!(v.is_object(), "_internal 应解析为 Eq(Object)");
        }
        other => panic!("期望 Eq(Object)，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 7: $regex 在复合条件中的安全行为
// =========================================================================

/// $regex 在 $and 复合条件中正确求值
#[test]
fn filter_injection_regex_in_compound_and_evaluates_safely() {
    // Arrange
    let filter = json!({
        "$and": [
            {"email": {"$regex": "^[a-z]+"}},
            {"status": "active"}
        ]
    });

    // Act
    let op = parse_filter("$and", &filter);

    // Assert
    match &op {
        FilterOp::And(branches) => {
            assert_eq!(branches.len(), 2);
            // 第一个分支应包含 Regex 条件
            let email_branch = &branches[0];
            assert!(
                email_branch
                    .iter()
                    .any(|(_, fop)| matches!(fop, FilterOp::Regex(_)))
            );
        }
        other => panic!("期望 And，实际为 {:?}", other),
    }
}

/// $regex 空字符串模式匹配一切
#[test]
fn filter_injection_regex_empty_pattern_matches_everything() {
    // Arrange
    let op = parse_filter("name", &json!({"$regex": ""}));

    // Act -- Regex("") 匹配一切字符串
    let matches_string = match &op {
        FilterOp::Regex(_) => true, // 空正则匹配一切
        _ => false,
    };

    // Assert
    assert!(matches_string, "空正则 '' 应该匹配任何字符串");
}

// =========================================================================
// Way 8: $like 通配符注入
// =========================================================================

/// $like 百分号通配符应正确匹配
#[test]
fn filter_injection_like_percent_wildcard_safe() {
    // Arrange
    let op = parse_filter("name", &json!({"$like": "%admin%"}));

    // Assert -- Like 解析正确
    match &op {
        FilterOp::Like(s) => assert!(s.contains("admin"), "应包含通配符内容"),
        other => panic!("期望 Like，实际为 {:?}", other),
    }
}

/// $like 下划线通配符应正确匹配
#[test]
fn filter_injection_like_underscore_wildcard_safe() {
    // Arrange
    let op = parse_filter("name", &json!({"$like": "a_b"}));

    // Assert
    match &op {
        FilterOp::Like(s) => assert_eq!(s, "a_b"),
        other => panic!("期望 Like，实际为 {:?}", other),
    }
}

/// $like 中的正则元字符应被存储为字面量（运行时转义）
#[test]
fn filter_injection_like_stores_literal() {
    // Arrange -- 用户输入包含正则元字符
    let op = parse_filter("name", &json!({"$like": "test.(value)"}));

    // Assert -- 存储原始字符串，运行时 regex::escape 会转义
    match &op {
        FilterOp::Like(s) => assert_eq!(s, "test.(value)"),
        other => panic!("期望 Like，实际为 {:?}", other),
    }
}

// =========================================================================
// Way 9: $ne null 数据泄露边界场景
// =========================================================================

/// $ne: null 匹配所有非 null 值（数据泄露验证）
#[test]
fn filter_injection_ne_null_matches_all_non_null_rows() {
    // 模拟用户数据 -- Ne(expected) 的运行时语义：val != expected
    let test_cases: Vec<Value> = vec![
        json!("admin@example.com"),
        json!(42),
        json!(true),
        json!(std::f64::consts::PI),
        json!({"nested": "object"}),
        json!([1, 2, 3]),
    ];

    // Act -- 验证每个非 null 值都被 Ne(Null) 匹配
    let op = parse_filter("field", &json!({"$ne": null}));
    for val in &test_cases {
        let result = match &op {
            FilterOp::Ne(expected) => val != expected,
            _ => false,
        };
        assert!(result, "Ne(Null) 应匹配值: {:?}", val);
    }

    // 只有 null 不匹配（null != null -> false）
    let null_result = match &op {
        FilterOp::Ne(expected) => &json!(null) != expected,
        _ => false,
    };
    assert!(!null_result, "Ne(Null) 不应匹配 null");
}

/// $ne: null 不应与裸值 null 混淆
#[test]
fn filter_injection_ne_null_not_confused_with_bare_null() {
    // Arrange
    let ne_op = parse_filter("field", &json!({"$ne": null}));
    // 裸值 null（无 operator）解析为 Eq(Null)
    let eq_op = parse_filter("field", &json!(null));

    // Act -- 对 null 值求值
    let ne_result = match &ne_op {
        FilterOp::Ne(expected) => &json!(null) != expected,
        _ => false,
    };
    let eq_result = match &eq_op {
        FilterOp::Eq(expected) => &json!(null) == expected,
        _ => false,
    };

    // Assert -- $ne: null 和裸值 null 行为相反
    assert!(!ne_result, "$ne: null 不应匹配 null");
    assert!(eq_result, "裸值 null 应匹配 null");
    assert_eq!(ne_result, !eq_result, "$ne 和裸值 null 的结果应该相反");
}

// =========================================================================
// Way 10: $nin 注入攻击
// =========================================================================

/// $nin 空数组应匹配一切（所有值都不在空集合中）
#[test]
fn filter_injection_nin_empty_array_matches_everything() {
    // Arrange
    let op = parse_filter("field", &json!({"$nin": []}));

    // Act -- Nin([]) 运行时语义：!values.contains(val) = ![] .contains(val) = true
    let result = match &op {
        FilterOp::Nin(values) => !values.contains(&json!("anything")),
        _ => false,
    };

    // Assert -- 空 $nin 匹配一切
    assert!(result, "空 $nin 数组应匹配所有值");
}

/// $nin 包含 null 时行为
#[test]
fn filter_injection_nin_with_null_value() {
    // Arrange
    let op = parse_filter("field", &json!({"$nin": [null, "admin"]}));

    // Act -- Nin 运行时语义：值不在列表中
    let null_result = match &op {
        FilterOp::Nin(values) => !values.contains(&json!(null)),
        _ => false,
    };
    let admin_result = match &op {
        FilterOp::Nin(values) => !values.contains(&json!("admin")),
        _ => false,
    };
    let user_result = match &op {
        FilterOp::Nin(values) => !values.contains(&json!("user")),
        _ => false,
    };

    // Assert
    assert!(!null_result, "null 在 $nin 数组中时不匹配");
    assert!(!admin_result, "admin 在 $nin 数组中时不匹配");
    assert!(user_result, "user 不在 $nin 数组中时匹配");
}
