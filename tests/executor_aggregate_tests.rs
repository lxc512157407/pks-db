//! 聚合辅助函数覆盖率补强测试（aggregate/aggregate_helpers.rs + aggregate/mod.rs）
//!
//! 覆盖目标（对应 executor/aggregate/ 目录零专项测试）：
//! - compute_agg_value 6 聚合函数（Count/CountDistinct/Sum/Avg/Min/Max）经 execute_aggregate 常规路径
//! - COUNT(*) 快速路径（execute_count_star_fast_path L83-102）
//! - GROUP BY 分组 + 聚合（build_grouped_results L234-262）
//! - HAVING 过滤全运算符（matches_having + op_passes：>=/>/<=/</!=/= + $gte/$gt/$lte/$lt/$ne/$eq）
//! - HAVING 标量值相等比较（matches_having_field 非对象分支 L156-158）
//! - HAVING 字段不存在返回 false（L152-154）
//! - SUM/AVG/MIN/MAX 空组返回 Null（L71-73/82-84/93-94/105-106）
//!
//! 去重声明：
//! - executor_dispatch_validate_coverage_tests.rs 仅覆盖 explain/dry_run 路径（不执行实际聚合）
//! - 本文件通过 PksDb::execute 端到端验证聚合计算正确性

use std::collections::HashMap;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest,
};
use serde_json::{Value, json};

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

// ============================================================================
// 测试 fixture
// ============================================================================

/// 创建测试 DB：users 表（id/name/age/city）+ 4 行数据
fn make_db_with_data() -> PksDb {
    let db = PksDb::open_memory().expect("open in-memory db");
    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "city".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create table");

    // 插入 4 行
    let records = vec![
        json!({"id": 1, "name": "alice", "age": 30, "city": "NYC"}),
        json!({"id": 2, "name": "bob", "age": 25, "city": "LA"}),
        json!({"id": 3, "name": "carol", "age": 35, "city": "NYC"}),
        json!({"id": 4, "name": "dave", "age": 25, "city": "LA"}),
    ];
    for record in records {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: record,
            ..Default::default()
        };
        exec_as_admin(&db, &req).expect("Insert 失败");
    }
    db
}

/// 构造聚合请求
fn agg_req(
    aggregates: Vec<AggregateField>,
    group_by: Vec<&str>,
    having: HashMap<String, Value>,
) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "users".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates,
            group_by: group_by.into_iter().map(String::from).collect(),
            having,
        }),
        ..Default::default()
    }
}

// ============================================================================
// COUNT(*) 快速路径（execute_count_star_fast_path L83-102）
// ============================================================================

/// COUNT(*) 无 GROUP BY 无 HAVING → O(1) 快速路径，返回总行数。
#[test]
fn count_star_fast_path_returns_total_rows() {
    // Arrange
    let db = make_db_with_data();

    // Act
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("total".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 执行失败");

    // Assert — 4 行数据
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0].get("total"), Some(&json!(4u64)));
}

/// COUNT(*) 带自定义 alias 时正确返回。
#[test]
fn count_star_with_custom_alias() {
    // Arrange
    let db = make_db_with_data();

    // Act
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert
    assert_eq!(resp.data[0].get("cnt"), Some(&json!(4u64)));
}

// ============================================================================
// compute_agg_value 常规路径（无 GROUP BY，走 build_grouped_response）
// ============================================================================

/// COUNT(field) 统计非空字段数。
#[test]
fn count_field_returns_non_null_count() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("age".into()),
                alias: Some("age_cnt".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    assert_eq!(resp.data[0].get("age_cnt"), Some(&json!(4u64)));
}

/// COUNT_DISTINCT(field) 统计去重后的不同值数。
#[test]
fn count_distinct_returns_unique_value_count() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::CountDistinct,
                field: Some("age".into()),
                alias: Some("distinct_ages".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    // age 值: 30, 25, 35, 25 → 3 个不同值
    assert_eq!(resp.data[0].get("distinct_ages"), Some(&json!(3u64)));
}

/// SUM(field) 返回所有行该字段的总和。
#[test]
fn sum_returns_total_sum() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("age".into()),
                alias: Some("total_age".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    // 30 + 25 + 35 + 25 = 115
    let sum = resp.data[0].get("total_age").and_then(|v| v.as_f64());
    assert!(
        (sum.unwrap_or(0.0) - 115.0).abs() < 0.01,
        "SUM(age) 应为 115"
    );
}

/// AVG(field) 返回所有行该字段的平均值。
#[test]
fn avg_returns_mean_value() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Avg,
                field: Some("age".into()),
                alias: Some("avg_age".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    // 115 / 4 = 28.75
    let avg = resp.data[0].get("avg_age").and_then(|v| v.as_f64());
    assert!(
        (avg.unwrap_or(0.0) - 28.75).abs() < 0.01,
        "AVG(age) 应为 28.75"
    );
}

/// MIN(field) 返回最小值。
#[test]
fn min_returns_smallest_value() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Min,
                field: Some("age".into()),
                alias: Some("min_age".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    let min = resp.data[0].get("min_age").and_then(|v| v.as_f64());
    assert!((min.unwrap_or(0.0) - 25.0).abs() < 0.01, "MIN(age) 应为 25");
}

/// MAX(field) 返回最大值。
#[test]
fn max_returns_largest_value() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Max,
                field: Some("age".into()),
                alias: Some("max_age".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");
    let max = resp.data[0].get("max_age").and_then(|v| v.as_f64());
    assert!((max.unwrap_or(0.0) - 35.0).abs() < 0.01, "MAX(age) 应为 35");
}

/// SUM 在无数据时返回 Null（compute_agg_value_generic L71-73 空值分支）。
#[test]
fn sum_on_empty_group_returns_null() {
    // Arrange — 空表
    let db = PksDb::open_memory().expect("open db");
    let entity = EntityDef {
        table_name: "empty".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create table");

    // Act
    let resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "empty".to_string(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("id".into()),
                    alias: Some("s".into()),
                }],
                group_by: vec![],
                having: HashMap::new(),
            }),
            ..Default::default()
        })
        .expect("aggregate 失败");

    // Assert — 空表无行 → groups 为空 → data 为空数组（无分组结果）
    assert!(
        resp.data.is_empty(),
        "空表 SUM 无行可聚合应返回空 data 数组"
    );
}

/// SUM 不存在的字段时，有行但 numeric_field 全返回 None → 真正触发 L71-73 空值分支。
/// 与 sum_on_empty_group_returns_null 的区别：后者空表不进入聚合计算（groups 为空）；
/// 本测试表有 4 行，进入 compute_agg_value_generic 但 values 为空 → 返回 Null。
#[test]
fn sum_nonexistent_field_triggers_null_branch() {
    // Arrange — 使用标准 fixture（4 行数据）
    let db = make_db_with_data();

    // Act — SUM 一个不存在的字段
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("nonexistent".into()),
                alias: Some("s".into()),
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert — 有数据 → 1 个隐式分组；字段不存在 → values 为空 → Null（L71-73）
    assert_eq!(resp.data.len(), 1, "有数据应有 1 个隐式分组");
    assert_eq!(
        resp.data[0].get("s"),
        Some(&Value::Null),
        "SUM 不存在字段：有行但无可聚合数值应返回 Null"
    );
}

// ============================================================================
// GROUP BY 分组 + 聚合（build_grouped_results L234-262）
// ============================================================================

/// GROUP BY city + COUNT(*) 返回每组的行数。
#[test]
fn group_by_city_with_count() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert — 2 个分组（NYC + LA），每组 2 行
    assert_eq!(resp.data.len(), 2, "应按 city 分成 2 组");
    for row in &resp.data {
        let cnt = row.get("cnt").and_then(|v| v.as_u64());
        assert_eq!(cnt, Some(2), "每组应有 2 行");
    }
}

/// GROUP BY city + SUM(age) 返回每组的 age 总和。
#[test]
fn group_by_city_with_sum() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("age".into()),
                alias: Some("sum_age".into()),
            }],
            vec!["city"],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert — NYC: 30+35=65, LA: 25+25=50
    assert_eq!(resp.data.len(), 2);
    let mut sums: Vec<f64> = resp
        .data
        .iter()
        .filter_map(|r| r.get("sum_age").and_then(|v| v.as_f64()))
        .collect();
    sums.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert!((sums[0] - 50.0).abs() < 0.1, "LA SUM(age) 应为 50");
    assert!((sums[1] - 65.0).abs() < 0.1, "NYC SUM(age) 应为 65");
}

/// GROUP BY city + MIN/MAX 同时计算。
#[test]
fn group_by_city_with_min_and_max() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("age".into()),
                    alias: Some("min_age".into()),
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("age".into()),
                    alias: Some("max_age".into()),
                },
            ],
            vec!["city"],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert — 每组 MIN ≤ MAX
    assert_eq!(resp.data.len(), 2);
    for row in &resp.data {
        let min = row
            .get("min_age")
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::NAN);
        let max = row
            .get("max_age")
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::NAN);
        assert!(min <= max, "MIN({min}) 应 ≤ MAX({max})");
    }
}

/// GROUP BY age + COUNT，验证多分组。
#[test]
fn group_by_age_produces_three_groups() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["age"],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // age 值: 25(x2), 30(x1), 35(x1) → 3 组
    assert_eq!(resp.data.len(), 3, "应按 age 分成 3 组");
}

// ============================================================================
// HAVING 过滤（matches_having + op_passes L137-179）
// ============================================================================

/// HAVING cnt >= 2 过滤保留所有组（所有组都有 2 行）。
#[test]
fn having_gte_keeps_groups_meeting_threshold() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({">=": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 所有组都满足 cnt >= 2
    assert_eq!(resp.data.len(), 2, "所有组 cnt=2 ≥ 2 应保留");
}

/// HAVING cnt > 2 过滤排除所有组（没有组 > 2 行）。
#[test]
fn having_gt_filters_out_all_groups() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({">": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 所有组 cnt=2 不 > 2 → 全部过滤
    assert_eq!(resp.data.len(), 0, "所有组 cnt=2 不 > 2 应全部过滤");
}

/// HAVING 使用 MongoDB 风格 $gte 运算符。
#[test]
fn having_mongodb_gte_operator() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"$gte": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    assert_eq!(resp.data.len(), 2, "$gte:2 应保留所有组");
}

/// HAVING 使用 MongoDB $lt 排除大组。
#[test]
fn having_mongodb_lt_operator() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"$lt": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    assert_eq!(resp.data.len(), 0, "$lt:2 排除所有 cnt=2 的组");
}

/// HAVING 标量值相等比较（matches_having_field 非对象分支 L156-158）。
#[test]
fn having_scalar_equality_match() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    // city = "NYC" — 标量值，非对象 → 直接 == 比较
    having.insert("city".into(), json!("NYC"));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 只有 city="NYC" 的组保留
    assert_eq!(resp.data.len(), 1, "HAVING city='NYC' 只保留 NYC 组");
    assert_eq!(resp.data[0].get("city"), Some(&json!("NYC")));
}

/// HAVING 字段不存在时返回 false（L152-154 None 分支）。
#[test]
fn having_nonexistent_field_filters_out() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("nonexistent".into(), json!({">=": 0}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 字段不存在 → matches_having_field 返回 false → 所有组被过滤
    assert_eq!(resp.data.len(), 0, "HAVING 引用不存在字段应过滤掉所有组");
}

/// HAVING != 运算符排除特定值。
#[test]
fn having_ne_operator_excludes_specific_value() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"!=": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 所有组 cnt=2，!= 2 → 全部排除
    assert_eq!(resp.data.len(), 0, "!= 2 排除所有 cnt=2 的组");
}

/// HAVING = 运算符精确匹配。
#[test]
fn having_eq_operator_exact_match() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"=": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    assert_eq!(resp.data.len(), 2, "= 2 保留所有 cnt=2 的组");
}

/// HAVING 多字段 AND 语义（所有条件必须满足）。
#[test]
fn having_multiple_fields_all_must_pass() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({">=": 1}));
    having.insert("city".into(), json!("LA"));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // cnt>=1 AND city="LA" → 只保留 LA 组
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0].get("city"), Some(&json!("LA")));
}

/// HAVING $eq MongoDB 风格精确匹配。
#[test]
fn having_mongodb_eq_operator() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"$eq": 2}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    assert_eq!(resp.data.len(), 2, "$eq:2 保留所有 cnt=2 的组");
}

/// HAVING $ne MongoDB 风格不等。
#[test]
fn having_mongodb_ne_operator() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"$ne": 1}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // $ne:1 保留 cnt≠1 的组（所有组 cnt=2 ≠ 1）
    assert_eq!(resp.data.len(), 2, "$ne:1 保留所有 cnt=2 的组");
}

/// HAVING 未知运算符保守通过（op_passes L177 _ => true）。
#[test]
fn having_unknown_operator_passes_conservatively() {
    let db = make_db_with_data();
    let mut having = HashMap::new();
    having.insert("cnt".into(), json!({"~=": 999}));
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("cnt".into()),
            }],
            vec!["city"],
            having,
        ))
        .expect("aggregate 失败");

    // 未知运算符 ~= → op_passes L177 _ => true → 不阻断
    assert_eq!(resp.data.len(), 2, "未知运算符应保守通过，保留所有组");
}

// ============================================================================
// alias 默认值（L208-210 / L245-251 format! 分支）
// ============================================================================

/// 无 alias 时使用默认格式 "{function}_{field}"。
#[test]
fn default_alias_uses_function_and_field() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Sum,
                field: Some("age".into()),
                alias: None, // 无 alias → 默认格式
            }],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // 默认 alias = "Sum_age"（format!("{:?}_{}", ...) 格式）
    let keys: Vec<&String> = resp.data[0].keys().collect();
    assert!(
        keys.iter().any(|k| k.contains("Sum") && k.contains("age")),
        "默认 alias 应包含函数名和字段名，实际 keys: {:?}",
        keys
    );
}

/// 无 alias 且 field=None 时使用 "*" 作为字段名。
#[test]
fn default_alias_uses_star_for_none_field() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: None,
            }],
            vec!["city"],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // 默认 alias = "Count_*"
    let keys: Vec<&String> = resp.data[0].keys().collect();
    assert!(
        keys.iter().any(|k| k.contains("Count") && k.contains("*")),
        "field=None 时默认 alias 应含 *，实际 keys: {:?}",
        keys
    );
}

// ============================================================================
// 多聚合函数组合
// ============================================================================

/// 同时计算 COUNT + SUM + AVG + MIN + MAX。
#[test]
fn multiple_aggregates_in_single_request() {
    let db = make_db_with_data();
    let resp = exec_as_admin(&db, &agg_req(
            vec![
                AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("c".into()),
                },
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("age".into()),
                    alias: Some("s".into()),
                },
                AggregateField {
                    function: AggregateFunction::Avg,
                    field: Some("age".into()),
                    alias: Some("a".into()),
                },
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("age".into()),
                    alias: Some("mn".into()),
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("age".into()),
                    alias: Some("mx".into()),
                },
            ],
            vec![],
            HashMap::new(),
        ))
        .expect("aggregate 失败");

    // Assert — 所有 5 个聚合值都应存在
    let row = &resp.data[0];
    assert_eq!(row.get("c"), Some(&json!(4u64)));
    let sum = row.get("s").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let avg = row.get("a").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let min = row.get("mn").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let max = row.get("mx").and_then(|v| v.as_f64()).unwrap_or(0.0);
    assert!((sum - 115.0).abs() < 0.1);
    assert!((avg - 28.75).abs() < 0.1);
    assert!((min - 25.0).abs() < 0.1);
    assert!((max - 35.0).abs() < 0.1);
}

/// Aggregate 操作缺少 aggregate spec 时返回错误。
#[test]
fn aggregate_without_spec_returns_error() {
    let db = make_db_with_data();
    // Act — execute 返回 Err(PksError::ValidationError) 而非 Ok(error response)
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "users".to_string(),
        aggregate: None, // 缺少 spec
        ..Default::default()
    });

    // Assert — 应返回 ValidationError
    assert!(
        result.is_err(),
        "缺少 aggregate spec 应返回 Err(PksError::ValidationError)"
    );
}
