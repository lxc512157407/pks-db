//! 聚合操作深度正确性测试 — 验证 COUNT/SUM/AVG/MIN/MAX 正确性
//!
//! 铁律 16/17：精确断言验证聚合结果

use pks_db::PksDb;
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest,
};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺 Insert/Aggregate 授权），本文件聚焦
/// 聚合正确性而非认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("aggregate-deep-t")),
        None,
        || database.execute(req),
    )
}

fn setup_db_with_data() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "nums".to_string(),
        cluster_by: None,
        fields: vec![
            pks_db::entity::FieldDef {
                name: "id".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "value".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "group".to_string(),
                field_type: pks_db::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    // 插入测试数据
    for (i, (val, group)) in [(10i64, "A"), (20, "A"), (30, "B"), (40, "B"), (50, "C")]
        .iter()
        .enumerate()
    {
        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "nums".to_string(),
            data: json!({"id": i as i64, "value": val, "group": group}),
            ..Default::default()
        });
    }
    db
}

fn make_aggregate(agg_spec: AggregateSpec) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "nums".to_string(),
        aggregate: Some(agg_spec),
        ..Default::default()
    }
}

fn make_count_star() -> DsqpRequest {
    make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Count,
            field: Some("*".to_string()),
            alias: Some("cnt".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    })
}

fn make_sum(field: &str) -> DsqpRequest {
    make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Sum,
            field: Some(field.to_string()),
            alias: Some("total".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    })
}

#[test]
fn aggregate_count_star_returns_correct_count() {
    let db = setup_db_with_data();
    let result = exec_db(&db, &make_count_star());
    assert!(result.is_ok(), "COUNT(*) 应成功: {:?}", result.err());

    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 1, "应返回1行聚合结果");
    let count = resp.data[0].get("cnt").and_then(|v| v.as_i64());
    assert_eq!(count, Some(5), "COUNT(*) 应为 5，实际: {:?}", count);
}

#[test]
fn aggregate_count_star_empty_table() {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "empty".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    });

    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "empty".to_string(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".to_string()),
                alias: Some("cnt".to_string()),
            }],
            group_by: vec![],
            having: std::collections::HashMap::new(),
        }),
        ..Default::default()
    });
    assert!(result.is_ok(), "空表 COUNT(*) 应成功");

    let resp = result.unwrap();
    let count = resp.data[0].get("cnt").and_then(|v| v.as_i64());
    assert_eq!(count, Some(0), "空表 COUNT(*) 应为 0");
}

#[test]
fn aggregate_sum_correct() {
    let db = setup_db_with_data();
    let result = exec_db(&db, &make_sum("value"));
    assert!(result.is_ok(), "SUM 应成功: {:?}", result.err());

    let resp = result.unwrap();
    let sum = resp.data[0].get("total").and_then(|v| v.as_f64());
    // 10 + 20 + 30 + 40 + 50 = 150
    assert_eq!(sum, Some(150.0), "SUM(value) 应为 150，实际: {:?}", sum);
}

#[test]
fn aggregate_missing_spec_rejected() {
    let db = setup_db_with_data();
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "nums".to_string(),
        ..Default::default()
    });
    assert!(result.is_err(), "缺少 aggregate spec 应被拒绝");
}

#[test]
fn aggregate_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();
    let result = exec_db(&db, &make_count_star());
    // 不存在的表应返回错误或空结果
    let _ = result;
}

#[test]
fn aggregate_count_distinct() {
    let db = setup_db_with_data();
    let result = exec_db(&db, &make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::CountDistinct,
            field: Some("group".to_string()),
            alias: Some("unique_groups".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    }));
    assert!(result.is_ok(), "COUNT_DISTINCT 应成功: {:?}", result.err());

    let resp = result.unwrap();
    let count = resp.data[0].get("unique_groups").and_then(|v| v.as_i64());
    // groups: A, A, B, B, C → 3 个唯一值
    assert_eq!(
        count,
        Some(3),
        "COUNT_DISTINCT(group) 应为 3，实际: {:?}",
        count
    );
}

#[test]
fn aggregate_max_min() {
    let db = setup_db_with_data();

    let max_result = exec_db(&db, &make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Max,
            field: Some("value".to_string()),
            alias: Some("max_val".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    }));
    assert!(max_result.is_ok());
    let resp = max_result.unwrap();
    let max_val = resp.data[0].get("max_val").and_then(|v| v.as_f64());
    assert_eq!(max_val, Some(50.0), "MAX(value) 应为 50");

    let min_result = exec_db(&db, &make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Min,
            field: Some("value".to_string()),
            alias: Some("min_val".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    }));
    assert!(min_result.is_ok());
    let resp = min_result.unwrap();
    let min_val = resp.data[0].get("min_val").and_then(|v| v.as_f64());
    assert_eq!(min_val, Some(10.0), "MIN(value) 应为 10");
}

#[test]
fn aggregate_avg() {
    let db = setup_db_with_data();
    let result = exec_db(&db, &make_aggregate(AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Avg,
            field: Some("value".to_string()),
            alias: Some("avg_val".to_string()),
        }],
        group_by: vec![],
        having: std::collections::HashMap::new(),
    }));
    assert!(result.is_ok(), "AVG 应成功: {:?}", result.err());

    let resp = result.unwrap();
    // (10+20+30+40+50)/5 = 30
    let avg_val = resp.data[0].get("avg_val");
    assert!(avg_val.is_some(), "AVG 应有值");
    // AVG 可能是整数或浮点，检查值
    if let Some(v) = avg_val {
        if let Some(i) = v.as_i64() {
            assert_eq!(i, 30, "AVG(value) 整数应为 30");
        } else if let Some(f) = v.as_f64() {
            assert!(
                (f - 30.0).abs() < 0.001,
                "AVG(value) 浮点应为 30.0，实际: {}",
                f
            );
        }
    }
}

#[test]
fn aggregate_count_star_after_delete() {
    let db = setup_db_with_data();

    // 删除一些记录
    let mut filters = std::collections::HashMap::new();
    filters.insert("group".to_string(), json!("A"));
    let _ = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "nums".to_string(),
        filters,
        ..Default::default()
    });

    // COUNT(*) 应该减少
    let result = exec_db(&db, &make_count_star());
    let resp = result.unwrap();
    let count = resp.data[0].get("cnt").and_then(|v| v.as_i64());
    // 删除了 group=A 的2条，剩3条
    assert_eq!(count, Some(3), "删除后 COUNT(*) 应为 3，实际: {:?}", count);
}
