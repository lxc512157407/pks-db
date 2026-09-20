//! $inc 类型污染bug验证测试
//!
//! Bug: numeric_update 总是返回 CompactValue::F64，
//! 导致 I64 字段经 $inc 后变成 F64（5 → 6.0），破坏类型一致性

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "count".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");
    db
}

fn get_count(db: &PksDb) -> Value {
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    resp.data
        .first()
        .and_then(|row| row.get("count").cloned())
        .unwrap_or(json!(null))
}

/// Bug验证：$inc 后 i64 字段类型应保持整数
#[test]
fn bug_inc_preserves_integer_type() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "count": 5}),
        ..Default::default()
    })
    .expect("插入失败");

    // 验证初始值是整数
    let initial = get_count(&db);
    println!("初始 count: {:?}", initial);
    assert!(initial.is_i64(), "初始值应为整数类型");

    // $inc
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        data: json!({"count": {"$inc": 1}}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("更新失败");

    let after_inc = get_count(&db);
    println!("$inc 后 count: {:?}", after_inc);

    // Bug：$inc 后变成了浮点数 6.0
    assert!(
        after_inc.is_i64(),
        "BUG: $inc 后 i64 字段类型被污染为 f64: {:?}（期望整数 6）",
        after_inc
    );
    assert_eq!(after_inc.as_i64(), Some(6));
}

/// Bug验证：多次 $inc 后类型应保持
#[test]
fn bug_inc_multiple_times_preserves_type() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "count": 0}),
        ..Default::default()
    })
    .expect("插入失败");

    // $inc 10次
    for _ in 0..10 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "test".to_string(),
            data: json!({"count": {"$inc": 1}}),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("更新失败");
    }

    let final_val = get_count(&db);
    println!("10次 $inc 后: {:?}", final_val);
    assert!(final_val.is_i64(), "10次$inc后应保持整数类型");
    assert_eq!(final_val.as_i64(), Some(10));
}

/// 对照：F64 字段 $inc 应保持 F64
#[test]
fn inc_on_float_field_stays_float() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "score".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "score": 1.5}),
        ..Default::default()
    })
    .expect("插入失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        data: json!({"score": {"$inc": 1}}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("更新失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let score = resp.data.first().and_then(|r| r.get("score")).unwrap();
    println!("F64字段 $inc 后: {:?}", score);
    // F64 字段应保持浮点
    assert!(score.is_f64(), "F64字段应保持浮点类型");
}
