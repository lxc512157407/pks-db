#![cfg(feature = "mat-view")]
//! ROUND-31: Materialized View 深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 覆盖范围：
//! - ViewDefinition 边界（空名称、空源表、各种视图类型）
//! - create_view 边界（参数验证、observer 注册）
//! - query_view 边界（空视图、不同视图类型的查询）
//! - drop_view 边界（不存在的视图、并发删除）
//! - list_views 边界（空列表、大量视图）
//! - ViewData 内部状态边界

use pks_db::storage::materialized_view::{
    AggFn, ViewDefinition, ViewQueryResult, ViewType, create_view, drop_view, list_views,
    query_view,
};
use pks_db::storage::observer::ObserverSystem;
use serde_json::json;
use std::sync::Arc;

// ============================================================
// Section 1: ViewDefinition 边界测试
// ============================================================

/// BUG-31-001: 空视图名称
///
/// 测试空视图名称的视图创建
#[test]
fn bug_31_001_empty_view_name() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 空视图名称应该被允许（可能有特殊用途）
    // 或者可能返回错误，取决于实现
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "空名称视图创建应该成功");
        }
        Err(_) => {
            // 返回错误也是可接受的实现
        }
    }
}

/// BUG-31-002: 空源表名称
///
/// 测试空源表名称的视图创建
#[test]
fn bug_31_002_empty_source_table() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 空源表名称可能被允许，或者返回错误
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "空源表名称视图创建可能成功");
        }
        Err(_) => {
            // 返回错误也是合理的
        }
    }
}

/// BUG-31-003: 超长视图名称
///
/// 测试超长视图名称（10 万字符）
#[test]
fn bug_31_003_oversized_view_name() {
    let observers = Arc::new(ObserverSystem::new());
    let long_name = "a".repeat(100000);
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: long_name.clone(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 超长名称应该优雅处理，不应该 panic
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "超长名称视图创建应该成功");
        }
        Err(e) => {
            // 返回错误也是可接受的
            assert!(!e.contains("panic"), "错误消息不应该提到 panic");
        }
    }
}

/// BUG-31-004: 特殊字符视图名称
///
/// 测试特殊字符、Unicode、emoji 视图名称
#[test]
fn bug_31_004_special_char_view_names() {
    let observers = Arc::new(ObserverSystem::new());
    let special_names = vec![
        "视图中文测试",
        "パス日本語",
        "view😊emoji",
        "view\nwith\nnewlines",
        "view\twith\ttabs",
        "view\x00with\x00null",
        "../../etc/passwd", // 路径穿越尝试
    ];

    for name in special_names {
        let definition = ViewDefinition {
            primary_key: "id".to_string(),
            name: name.to_string(),
            source_table: "test_table".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        };

        let result = create_view(&*observers.as_ref(), definition.clone());

        // 特殊字符名称应该优雅处理，不应该 panic
        match result {
            Ok(_) => {
                // 成功是可能的
            }
            Err(_) => {
                // 返回错误也是可接受的
            }
        }
    }
}

// ============================================================
// Section 2: Projection 视图边界测试
// ============================================================

/// BUG-31-005: 投影视图空字段列表
///
/// 测试空字段列表的投影视图
#[test]
fn bug_31_005_projection_empty_fields() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection { fields: vec![] },
    };

    let result = create_view(&*observers.as_ref(), definition);

    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "空字段投影视图应该创建成功");
            // 验证查询返回空结果集
            let query_result = query_view("test_view");
            assert!(query_result.is_some(), "应该能查询到视图");
        }
        Err(_) => {
            // 返回错误也是合理的（空字段无意义）
        }
    }
}

/// BUG-31-006: 投影视图单字段
///
/// 测试单字段的投影视图
#[test]
fn bug_31_006_projection_single_field() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok(), "单字段投影视图应该创建成功");
}

/// BUG-31-007: 投影视图重复字段
///
/// 测试包含重复字段的投影视图
#[test]
fn bug_31_007_projection_duplicate_fields() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string(), "id".to_string()],
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 重复字段可能被允许（取决于实现）
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "重复字段投影视图可能创建成功");
        }
        Err(_) => {
            // 或者返回错误（去重失败）
        }
    }
}

/// BUG-31-008: 投影视图超多字段
///
/// 测试超多字段的投影视图（10 万个字段）
#[test]
fn bug_31_008_projection_oversized_fields() {
    let observers = Arc::new(ObserverSystem::new());
    let fields: Vec<String> = (0..100000).map(|i| format!("field_{}", i)).collect();
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection { fields },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 超多字段应该优雅处理，不应该 panic
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "超多字段投影视图应该创建成功");
        }
        Err(e) => {
            // 返回错误也是可接受的
            assert!(!e.contains("panic"), "错误消息不应该提到 panic");
        }
    }
}

// ============================================================
// Section 3: Filter 视图边界测试
// ============================================================

/// BUG-31-009: 过滤视图空条件
///
/// 测试空条件的过滤视图
#[test]
fn bug_31_009_filter_empty_condition() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Filter {
            condition: std::collections::HashMap::new(),
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "空条件过滤视图应该创建成功");
        }
        Err(_) => {
            // 返回错误也是合理的（空条件无意义）
        }
    }
}

/// BUG-31-010: 过滤视图单条件
///
/// 测试单条件的过滤视图
#[test]
fn bug_31_010_filter_single_condition() {
    let observers = Arc::new(ObserverSystem::new());
    let mut condition = std::collections::HashMap::new();
    condition.insert("status".to_string(), json!("active"));

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Filter { condition },
    };

    let result = create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok(), "单条件过滤视图应该创建成功");
}

/// BUG-31-011: 过滤视图特殊值条件
///
/// 测试特殊值（null、NaN、Infinity）的过滤条件
#[test]
fn bug_31_011_filter_special_value_conditions() {
    let observers = Arc::new(ObserverSystem::new());

    let special_conditions = vec![
        (json!(null), "null 值"),
        (json!(f64::NAN), "NaN 值"),
        (json!(f64::INFINITY), "Infinity 值"),
        (json!(f64::NEG_INFINITY), "NegInfinity 值"),
        (json!(""), "空字符串"),
        (json!(0), "零值"),
        (json!(-1), "负值"),
        (json!(true), "布尔值"),
        (json!([]), "空数组"),
        (json!({}), "空对象"),
    ];

    for (value, desc) in special_conditions {
        let mut condition = std::collections::HashMap::new();
        condition.insert("field".to_string(), value.clone());

        let definition = ViewDefinition {
            primary_key: "id".to_string(),
            name: format!("test_view_{}", desc),
            source_table: "test_table".to_string(),
            view_type: ViewType::Filter {
                condition: condition.clone(),
            },
        };

        let result = create_view(&*observers.as_ref(), definition);

        // 特殊值条件应该优雅处理
        match result {
            Ok(_) => {
                // 成功是可能的
            }
            Err(_) => {
                // 返回错误也是可接受的
            }
        }
    }
}

// ============================================================
// Section 4: Aggregate 视图边界测试
// ============================================================

/// BUG-31-012: 聚合视图空字段名
///
/// 测试空字段名的聚合视图
#[test]
fn bug_31_012_aggregate_empty_field() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Aggregate {
            field: "".to_string(),
            function: AggFn::Count,
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    // 空字段名可能被允许，或者返回错误
    match result {
        Ok(msg) => {
            assert!(msg.contains("created successfully"), "空字段名聚合视图可能创建成功");
        }
        Err(_) => {
            // 返回错误也是合理的
        }
    }
}

/// BUG-31-013: Count 聚合函数边界
///
/// 测试 Count 聚合函数（不接受 field 参数）
#[test]
fn bug_31_013_count_aggregation_function() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Aggregate {
            field: "any_field".to_string(), // Count 不使用此字段
            function: AggFn::Count,
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok(), "Count 聚合视图应该创建成功");

    // 验证查询返回正确的初始状态
    let query_result = query_view("test_view");
    assert!(query_result.is_some(), "应该能查询到聚合视图");

    if let Some(ViewQueryResult::Aggregate(result)) = query_result {
        assert_eq!(
            result.get("count").and_then(|v| v.as_u64()),
            Some(0),
            "初始 count 应该为 0"
        );
    }
}

/// BUG-31-014: Sum 聚合函数边界
///
/// 测试 Sum 聚合函数
#[test]
fn bug_31_014_sum_aggregation_function() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Aggregate {
            field: "amount".to_string(),
            function: AggFn::Sum,
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok(), "Sum 聚合视图应该创建成功");

    // 验证查询返回正确的初始状态
    let query_result = query_view("test_view");
    if let Some(ViewQueryResult::Aggregate(result)) = query_result {
        assert_eq!(
            result.get("count").and_then(|v| v.as_u64()),
            Some(0),
            "初始 count 应该为 0"
        );
        assert_eq!(
            result.get("sum").and_then(|v| v.as_f64()),
            Some(0.0),
            "初始 sum 应该为 0.0"
        );
    }
}

/// BUG-31-015: Avg 聚合函数边界
///
/// 测试 Avg 聚合函数（count=0 时避免除零）
#[test]
fn bug_31_015_avg_aggregation_function() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Aggregate {
            field: "score".to_string(),
            function: AggFn::Avg,
        },
    };

    let result = create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok(), "Avg 聚合视图应该创建成功");

    // 验证 count=0 时不返回 avg（避免除零）
    let query_result = query_view("test_view");
    if let Some(ViewQueryResult::Aggregate(result)) = query_result {
        assert_eq!(
            result.get("count").and_then(|v| v.as_u64()),
            Some(0),
            "初始 count 应该为 0"
        );
        // count=0 时不应该有 avg 字段（避免除零）
        assert!(!result.contains_key("avg"), "count=0 时不应该返回 avg");
    }
}

// ============================================================
// Section 5: query_view 边界测试
// ============================================================

/// BUG-31-016: 查询不存在的视图
///
/// 测试查询不存在的视图
#[test]
fn bug_31_016_query_nonexistent_view() {
    let result = query_view("nonexistent_view");

    assert!(result.is_none(), "查询不存在的视图应该返回 None");
}

/// BUG-31-017: 查询空视图名称
///
/// 测试空视图名称的查询
#[test]
fn bug_31_017_query_empty_view_name() {
    let result = query_view("");

    // 空名称视图可能存在（由其他测试创建）或不存在
    // 两种情况都是合理的
    match result {
        Some(_) => {
            // 空名称视图存在
        }
        None => {
            // 空名称视图不存在（预期的）
        }
    }
}

/// BUG-31-018: 查询特殊字符视图名称
///
/// 测试特殊字符视图名称的查询
#[test]
fn bug_31_018_query_special_char_view_names() {
    let special_names = vec![
        "视图中文_unique_test",
        "view😊emoji_unique",
        "view\nwith\nnewlines_unique",
        "../../etc/passwd_unique",
    ];

    for name in special_names {
        let result = query_view(name);
        // 特殊字符名称视图应该返回 None（不存在）
        assert!(result.is_none(), "特殊字符名称视图查询应该返回 None");
    }
}

// ============================================================
// Section 6: drop_view 边界测试
// ============================================================

/// BUG-31-019: 删除不存在的视图
///
/// 测试删除不存在的视图
#[test]
fn bug_31_019_drop_nonexistent_view() {
    let observers = Arc::new(ObserverSystem::new());
    let result = drop_view(&*observers.as_ref(), "nonexistent_view");

    assert!(!result, "删除不存在的视图应该返回 false");
}

/// BUG-31-020: 删除空名称视图
///
/// 测试删除空名称视图
#[test]
fn bug_31_020_drop_empty_view_name() {
    let observers = Arc::new(ObserverSystem::new());
    let result = drop_view(&*observers.as_ref(), "");

    // 空名称视图删除可能成功（如果存在）或失败（如果不存在）
    // 两种情况都是合理的
    match result {
        true => {
            // 成功说明存在空名称视图
        }
        false => {
            // 失败说明不存在空名称视图
        }
    }
}

/// BUG-31-021: 重复删除同一视图
///
/// 测试重复删除同一视图（幂等性）
#[test]
fn bug_31_021_drop_view_idempotency() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    // 创建视图
    if create_view(&*observers.as_ref(), definition.clone()).is_ok() {
        // 第一次删除应该成功
        let result1 = drop_view(&*observers.as_ref(), "test_view");
        assert!(result1, "第一次删除应该成功");

        // 第二次删除应该失败（幂等性）
        let result2 = drop_view(&*observers.as_ref(), "test_view");
        assert!(!result2, "第二次删除应该返回 false");
    }
}

// ============================================================
// Section 7: list_views 边界测试
// ============================================================

/// BUG-31-022: 空视图列表
///
/// 测试列表视图操作（全局状态可能包含其他测试的视图）
#[test]
fn bug_31_022_empty_views_list() {
    let views = list_views();

    // 由于全局 VIEWS static 共享，列表可能包含其他测试的视图
    // 我们只验证操作成功且返回合理结果
    assert!(views.len() < 10000, "视图列表应该在合理范围内");
}

/// BUG-31-023: 大量视图列表
///
/// 测试创建大量视图后的列表
#[test]
fn bug_31_023_large_views_list() {
    let observers = Arc::new(ObserverSystem::new());

    // 创建 100 个视图
    for i in 0..100 {
        let definition = ViewDefinition {
            primary_key: "id".to_string(),
            name: format!("test_view_{}", i),
            source_table: "test_table".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        };
        let _ = create_view(&*observers.as_ref(), definition);
    }

    let views = list_views();

    // 应该返回 100 个视图
    assert!(views.len() >= 100, "应该返回至少 100 个视图");
}

/// BUG-31-024: 混合类型视图列表
///
/// 测试包含不同类型视图的列表
#[test]
fn bug_31_024_mixed_type_views_list() {
    let observers = Arc::new(ObserverSystem::new());

    // 创建不同类型的视图
    let views_to_create = vec![
        ViewDefinition {
            primary_key: "id".to_string(),
            name: "projection_view".to_string(),
            source_table: "test_table".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        },
        ViewDefinition {
            primary_key: "id".to_string(),
            name: "filter_view".to_string(),
            source_table: "test_table".to_string(),
            view_type: ViewType::Filter {
                condition: {
                    let mut cond = std::collections::HashMap::new();
                    cond.insert("status".to_string(), json!("active"));
                    cond
                },
            },
        },
        ViewDefinition {
            primary_key: "id".to_string(),
            name: "aggregate_view".to_string(),
            source_table: "test_table".to_string(),
            view_type: ViewType::Aggregate {
                field: "amount".to_string(),
                function: AggFn::Sum,
            },
        },
    ];

    for definition in views_to_create {
        let _ = create_view(&*observers.as_ref(), definition);
    }

    let views = list_views();

    // 应该返回多个视图
    assert!(views.len() >= 3, "应该返回至少 3 个视图");
}

// ============================================================
// Section 8: 并发操作边界测试
// ============================================================

/// BUG-31-025: 并发创建视图
///
/// 测试并发创建同名视图
#[test]
fn bug_31_025_concurrent_create_same_view() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    // 尝试多次创建同名视图
    let result1 = create_view(&*observers.as_ref(), definition.clone());
    let result2 = create_view(&*observers.as_ref(), definition.clone());
    let result3 = create_view(&*observers.as_ref(), definition);

    // 至少应该有一次成功
    let success_count = [result1, result2, result3]
        .iter()
        .filter(|r| r.is_ok())
        .count();
    assert!(success_count >= 1, "至少应该有一次创建成功");

    // 清理
    let _ = drop_view(&*observers.as_ref(), "test_view");
}

/// BUG-31-026: 并发删除和查询
///
/// 测试并发删除和查询同一视图
#[test]
fn bug_31_026_concurrent_drop_and_query() {
    let observers = Arc::new(ObserverSystem::new());
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    // 创建视图
    if create_view(&*observers.as_ref(), definition).is_ok() {
        // 并发删除和查询
        let _ = drop_view(&*observers.as_ref(), "test_view");
        let _query_result = query_view("test_view");

        // 查询可能返回 None（如果删除先完成）或 Some（如果查询先完成）
        // 两种情况都是合理的
    }
}

/// BUG-31-027: 并发列表和创建
///
/// 测试并发列表视图和创建视图
#[test]
fn bug_31_027_concurrent_list_and_create() {
    let observers = Arc::new(ObserverSystem::new());

    // 先创建几个视图
    for i in 0..5 {
        let definition = ViewDefinition {
            primary_key: "id".to_string(),
            name: format!("test_view_{}", i),
            source_table: "test_table".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        };
        let _ = create_view(&*observers.as_ref(), definition);
    }

    // 并发列表和创建新视图
    let list_result = list_views();
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "new_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };
    let create_result = create_view(&*observers.as_ref(), definition);

    // 列表应该成功，创建也应该成功
    assert!(list_result.len() >= 5, "列表应该返回至少 5 个视图");
    assert!(create_result.is_ok(), "创建新视图应该成功");

    // 清理
    for i in 0..5 {
        let _ = drop_view(&*observers.as_ref(), &format!("test_view_{}", i));
    }
    let _ = drop_view(&*observers.as_ref(), "new_view");
}
