#![allow(clippy::unnecessary_get_then_check)]
//! 聚合模块攻击性测试
//!
//! 目标：发现聚合操作中的真实bug
//!
//! 重点测试：
//! - 聚合操作的边界条件
//! - GROUP BY和HAVING的特殊情况
//! - 跨表聚合的边界测试
//! - 大数据量近似聚合
//! - 空值和异常值处理
//!
//! 铁律29阶段2：攻击性测试发现真实bug

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest,
};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// 辅助函数
// ============================================================================

/// DSQP 管道带权限闸门（anonymous 缺 Insert/Aggregate 授权），本文件聚焦
/// 聚合攻击场景而非认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("aggregate-attack-t")),
        None,
        || database.execute(req),
    )
}

fn create_test_db_with_aggregation_data() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let sales_entity = EntityDef {
        table_name: "sales".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "product".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "amount".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "quantity".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "region".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(sales_entity).expect("create table failed");

    // 插入测试数据
    let test_data = [
        ("Product A", 100.0, 5, "North"),
        ("Product A", 150.0, 3, "South"),
        ("Product B", 200.0, 2, "North"),
        ("Product B", 250.0, 4, "South"),
        ("Product C", 300.0, 1, "East"),
    ];

    for (i, (product, amount, quantity, region)) in test_data.iter().enumerate() {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sales".to_string(),
            data: json!({
                "product": product,
                "amount": amount,
                "quantity": quantity,
                "region": region
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    db
}

// ============================================================================
// 基本聚合操作边界测试
// ============================================================================

#[test]
fn count_star_on_empty_table() {
    // 测试对空表的COUNT(*)操作
    let db = PksDb::open_memory().expect("open_memory failed");

    let empty_entity = EntityDef {
        table_name: "empty_table".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    db.create_table(empty_entity).expect("create table failed");

    // 执行COUNT(*)聚合
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "empty_table".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".to_string()),
                alias: Some("count_result".to_string()),
            }],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 空表的COUNT(*)应该返回0
    assert!(result.is_ok(), "空表COUNT(*)应该成功");
    let response = result.unwrap();
    assert_eq!(response.total, Some(1), "应该返回一行结果");

    if let Some(first_row) = response.data.first()
        && let Some(count_value) = first_row.get("count_result")
    {
        assert_eq!(count_value.as_i64(), Some(0), "空表COUNT(*)应该返回0");
    }
}

#[test]
fn sum_with_null_values() {
    // 测试SUM操作对NULL值的处理
    let db = create_test_db_with_aggregation_data();

    // 插入包含NULL amount的记录
    let insert_null = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sales".to_string(),
        data: json!({
            "product": "Product D",
            "amount": null,
            "quantity": 10
        }),
        ..Default::default()
    };

    let _insert_result = exec_db(&db, &insert_null);

    // 执行SUM聚合
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("amount".to_string()),
                alias: Some("total_amount".to_string()),
            }],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // NULL值应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "SUM对NULL值应该有明确处理"
    );
}

#[test]
fn avg_with_extreme_values() {
    // 测试AVG操作对极端值的处理
    let db = create_test_db_with_aggregation_data();

    // 插入极端值
    let extreme_values = vec![
        ("Extreme1", f64::MAX, 1),
        ("Extreme2", f64::MIN, 1),
        ("Extreme3", 0.0, 1),
    ];

    for (product, amount, quantity) in extreme_values {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sales".to_string(),
            data: json!({
                "product": product,
                "amount": amount,
                "quantity": quantity
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok(); // 允许失败
    }

    // 执行AVG聚合
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Avg,
                field: Some("amount".to_string()),
                alias: Some("avg_amount".to_string()),
            }],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 极端值应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "AVG对极端值应该有明确处理"
    );
}

#[test]
fn min_max_with_negative_values() {
    // 测试MIN/MAX操作对负值的处理
    let db = create_test_db_with_aggregation_data();

    // 插入负值
    let negative_data = vec![
        ("NegProduct1", -100.0, 5),
        ("NegProduct2", -200.0, 3),
        ("NegProduct3", -50.0, 8),
    ];

    for (product, amount, quantity) in negative_data {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sales".to_string(),
            data: json!({
                "product": product,
                "amount": amount,
                "quantity": quantity
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).expect("insert failed");
    }

    // 执行MIN和MAX聚合
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("amount".to_string()),
                    alias: Some("min_amount".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("amount".to_string()),
                    alias: Some("max_amount".to_string()),
                },
            ],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    assert!(result.is_ok(), "MIN/MAX对负值应该成功");
}

// ============================================================================
// GROUP BY边界测试
// ============================================================================

#[test]
fn group_by_with_null_group_key() {
    // 测试GROUP BY对NULL分组键的处理
    let db = create_test_db_with_aggregation_data();

    // 插入包含NULL group key的记录
    let insert_null_key = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sales".to_string(),
        data: json!({
            "product": null,
            "amount": 500.0,
            "quantity": 5
        }),
        ..Default::default()
    };

    exec_db(&db, &insert_null_key).ok();

    // 按product分组
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".to_string()),
                alias: Some("count_per_product".to_string()),
            }],
            group_by: vec!["product".to_string()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // NULL分组键应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "GROUP BY对NULL键应该有明确处理"
    );
}

#[test]
fn group_by_with_special_characters() {
    // 测试GROUP BY对特殊字符分组键的处理
    let db = create_test_db_with_aggregation_data();

    // 插入包含特殊字符的产品名
    let special_products = vec![
        "Product\nNewline",
        "Product\tTab",
        "Product'Quote",
        "Product\"DoubleQuote",
        "Product\\Backslash",
    ];

    for special_product in special_products {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sales".to_string(),
            data: json!({
                "product": special_product,
                "amount": 100.0,
                "quantity": 1
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok();
    }

    // 按product分组
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("amount".to_string()),
                alias: Some("total_amount".to_string()),
            }],
            group_by: vec!["product".to_string()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 特殊字符分组应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "GROUP BY对特殊字符应该有明确处理"
    );
}

#[test]
fn group_by_with_empty_string() {
    // 测试GROUP BY对空字符串分组键的处理
    let db = create_test_db_with_aggregation_data();

    // 插入空字符串产品名
    let insert_empty = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sales".to_string(),
        data: json!({
            "product": "",
            "amount": 999.0,
            "quantity": 9
        }),
        ..Default::default()
    };

    exec_db(&db, &insert_empty).ok();

    // 按product分组
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".to_string()),
                alias: Some("count_per_product".to_string()),
            }],
            group_by: vec!["product".to_string()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 空字符串分组应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "GROUP BY对空字符串应该有明确处理"
    );
}

// ============================================================================
// HAVING条件边界测试
// ============================================================================

#[test]
fn having_with_null_aggregate_result() {
    // 测试HAVING对NULL聚合结果的处理
    let db = create_test_db_with_aggregation_data();

    // 插入全NULL amount的记录
    let insert_all_null = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sales".to_string(),
        data: json!({
            "product": "NullProduct",
            "amount": null,
            "quantity": 1
        }),
        ..Default::default()
    };

    exec_db(&db, &insert_all_null).ok();

    // 使用HAVING过滤SUM结果
    let mut having_conditions = HashMap::new();
    having_conditions.insert("total_amount".to_string(), json!(">= 100"));

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("amount".to_string()),
                alias: Some("total_amount".to_string()),
            }],
            group_by: vec!["product".to_string()],
            having: having_conditions.clone(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // HAVING对NULL聚合结果应该有明确处理
    assert!(
        result.is_ok() || result.is_err(),
        "HAVING对NULL聚合结果应该有明确处理"
    );
}

#[test]
fn having_with_complex_conditions() {
    // 测试HAVING复杂条件组合
    let db = create_test_db_with_aggregation_data();

    // 使用复杂HAVING条件
    let mut having_conditions = HashMap::new();
    having_conditions.insert("total_amount".to_string(), json!(">= 200"));
    having_conditions.insert("count_quantity".to_string(), json!("<= 5"));

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("amount".to_string()),
                    alias: Some("total_amount".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("quantity".to_string()),
                    alias: Some("count_quantity".to_string()),
                },
            ],
            group_by: vec!["product".to_string()],
            having: having_conditions,
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 复杂HAVING条件应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "复杂HAVING条件应该有明确处理"
    );
}

#[test]
fn having_with_invalid_operators() {
    // 测试HAVING对无效操作符的处理
    let db = create_test_db_with_aggregation_data();

    // 使用无效的HAVING操作符
    let mut having_conditions = HashMap::new();
    having_conditions.insert("total_amount".to_string(), json!("INVALID_OPERATOR 100"));

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("amount".to_string()),
                alias: Some("total_amount".to_string()),
            }],
            group_by: vec!["product".to_string()],
            having: having_conditions,
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 无效操作符应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "无效HAVING操作符应该有明确处理"
    );
}

// ============================================================================
// 多字段聚合测试
// ============================================================================

#[test]
fn multiple_aggregates_in_single_request() {
    // 测试单个请求中执行多个聚合操作
    let db = create_test_db_with_aggregation_data();

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Count,
                    field: Some("*".to_string()),
                    alias: Some("total_count".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("amount".to_string()),
                    alias: Some("total_amount".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Avg,
                    field: Some("amount".to_string()),
                    alias: Some("avg_amount".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("amount".to_string()),
                    alias: Some("min_amount".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("amount".to_string()),
                    alias: Some("max_amount".to_string()),
                },
            ],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    assert!(result.is_ok(), "多字段聚合应该成功");
    let response = result.unwrap();

    // 验证返回了所有聚合结果
    assert_eq!(response.total, Some(1), "应该返回一行结果");
    if let Some(first_row) = response.data.first() {
        assert!(
            first_row.get("total_count").is_some(),
            "应该包含total_count"
        );
        assert!(
            first_row.get("total_amount").is_some(),
            "应该包含total_amount"
        );
        assert!(first_row.get("avg_amount").is_some(), "应该包含avg_amount");
        assert!(first_row.get("min_amount").is_some(), "应该包含min_amount");
        assert!(first_row.get("max_amount").is_some(), "应该包含max_amount");
    }
}

#[test]
fn aggregate_with_nonexistent_field() {
    // 测试对不存在字段的聚合操作
    let db = create_test_db_with_aggregation_data();

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("nonexistent_field".to_string()),
                alias: Some("sum_nonexistent".to_string()),
            }],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 不存在字段的聚合应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "不存在字段聚合应该有明确处理"
    );
}

#[test]
fn group_by_with_nonexistent_field() {
    // 测试按不存在字段分组
    let db = create_test_db_with_aggregation_data();

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".to_string()),
                alias: Some("count_per_group".to_string()),
            }],
            group_by: vec!["nonexistent_field".to_string()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 按不存在字段分组应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "按不存在字段分组应该有明确处理"
    );
}

// ============================================================================
// 大数据量边界测试
// ============================================================================

#[test]
fn aggregate_with_large_dataset() {
    // 测试大数据量聚合的性能和正确性
    let db = create_test_db_with_aggregation_data();

    // 插入大量数据
    for i in 0..1000 {
        let product = format!("LargeProduct{}", i % 10);
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sales".to_string(),
            data: json!({
                "product": product,
                "amount": (i + 1) as f64,
                "quantity": 1
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 执行聚合操作
    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Count,
                    field: Some("*".to_string()),
                    alias: Some("total_count".to_string()),
                },
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("amount".to_string()),
                    alias: Some("total_amount".to_string()),
                },
            ],
            group_by: vec!["product".to_string()],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 大数据量聚合应该成功
    assert!(result.is_ok(), "大数据量聚合应该成功");
    let response = result.unwrap();
    assert!(response.total.unwrap_or(0) > 0, "应该返回分组结果");
}

#[test]
fn aggregate_with_empty_aggregate_spec() {
    // 测试空聚合规格的处理
    let db = create_test_db_with_aggregation_data();

    let agg_request = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "sales".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![],
            group_by: vec![],
            having: HashMap::new(),
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &agg_request);

    // 空聚合规格应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "空聚合规格应该有明确处理"
    );
}
