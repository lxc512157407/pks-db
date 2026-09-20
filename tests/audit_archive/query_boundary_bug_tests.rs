//! 查询边界变异攻击：limit/offset/sort/aggregate
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination};
use serde_json::json;

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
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
                name: "v".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");
    for i in 1..=10 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data: json!({"id": i, "v": (i * 10) % 30}),
            ..Default::default()
        })
        .expect("插入失败");
    }
    db
}

/// limit=0 应返回空
#[test]
fn limit_zero_returns_empty() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            pagination: Some(Pagination {
                limit: 0,
                offset: 0,
            }),
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(resp.data.len(), 0, "limit=0 应返回空");
}

/// offset 超过总数应返回空
#[test]
fn offset_beyond_total() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            pagination: Some(Pagination {
                limit: 100,
                offset: 1000,
            }),
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(resp.data.len(), 0, "offset超过总数应返回空");
}

/// 排序正确性
#[test]
fn sort_correctness() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            order_by: vec![OrderBy {
                field: "v".to_string(),
                direction: pks_db::protocol::SortDirection::Asc,
                nulls_first: None,
            }],
            ..Default::default()
        })
        .expect("查询失败");
    let vs: Vec<_> = resp
        .data
        .iter()
        .map(|r| r.get("v").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
    println!("按v排序: {:?}", vs);
    for w in vs.windows(2) {
        assert!(w[0] <= w[1], "排序应非递减: {:?}", vs);
    }
}

/// 降序排序
#[test]
fn sort_desc_correctness() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            order_by: vec![OrderBy {
                field: "v".to_string(),
                direction: pks_db::protocol::SortDirection::Desc,
                nulls_first: None,
            }],
            ..Default::default()
        })
        .expect("查询失败");
    let vs: Vec<_> = resp
        .data
        .iter()
        .map(|r| r.get("v").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
    println!("按v降序: {:?}", vs);
    for w in vs.windows(2) {
        assert!(w[0] >= w[1], "降序应非递增: {:?}", vs);
    }
}

/// delete 全表保护
#[test]
fn delete_without_filter_protected() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("应返回响应");
    assert_eq!(resp.status, "error", "空filter delete 应被全表保护拒绝");
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(r.data.len(), 10, "全表保护应保留所有数据");
}

/// update 全表保护
#[test]
fn update_without_filter_protected() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "t".to_string(),
            data: json!({"v": 999}),
            ..Default::default()
        })
        .expect("应返回响应");
    assert_eq!(resp.status, "error", "空filter update 应被保护");
}

/// limit 等于上限（1000）应正常返回
#[test]
fn large_limit_at_max() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            pagination: Some(Pagination {
                limit: 1000,
                offset: 0,
            }),
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(resp.data.len(), 10, "limit=1000（上限）应返回全部10条");
}

/// limit 超过上限应被拒绝（设计决策：防大查询）
#[test]
fn limit_over_max_rejected() {
    let db = make_db();
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        pagination: Some(Pagination {
            limit: 100_000,
            offset: 0,
        }),
        ..Default::default()
    });
    assert!(resp.is_err(), "超上限 limit 应被拒绝");
}

/// u64::MAX limit（capacity overflow 风险）
#[test]
fn u64_max_limit_no_overflow() {
    let db = make_db();
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        pagination: Some(Pagination {
            limit: u64::MAX,
            offset: 0,
        }),
        ..Default::default()
    });
    match resp {
        Ok(r) => assert_eq!(r.data.len(), 10, "u64::MAX limit 不应 overflow"),
        Err(e) => println!("u64::MAX limit 错误: {}", e),
    }
}

/// limit + offset 组合
#[test]
fn limit_offset_combination() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            pagination: Some(Pagination {
                limit: 3,
                offset: 5,
            }),
            order_by: vec![OrderBy {
                field: "id".to_string(),
                direction: pks_db::protocol::SortDirection::Asc,
                nulls_first: None,
            }],
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(resp.data.len(), 3, "limit=3 offset=5 应返回3条");
    let ids: Vec<_> = resp
        .data
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(0))
        .collect();
    assert_eq!(ids, vec![6, 7, 8], "offset=5 应跳过前5条");
}

/// 排序字段不存在的处理
#[test]
fn sort_by_nonexistent_field() {
    let db = make_db();
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        order_by: vec![OrderBy {
            field: "nonexistent".to_string(),
            direction: pks_db::protocol::SortDirection::Asc,
            nulls_first: None,
        }],
        ..Default::default()
    });
    // 不应panic
    match resp {
        Ok(r) => assert_eq!(r.data.len(), 10, "按不存在字段排序应返回全部"),
        Err(e) => println!("按不存在字段排序错误（可接受）: {}", e),
    }
}
