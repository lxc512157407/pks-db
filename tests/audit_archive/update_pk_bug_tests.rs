//! update 修改主键的索引一致性变异攻击
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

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
    db
}

fn get(db: &PksDb, id: i64) -> Option<i64> {
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        filters: HashMap::from([("id".to_string(), json!(id))]),
        ..Default::default()
    })
    .ok()
    .and_then(|r| r.data.into_iter().next())
    .and_then(|row| row.get("v").and_then(|v| v.as_i64()))
}

/// update 修改主键 id 到新值
#[test]
fn update_change_primary_key() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        ..Default::default()
    })
    .expect("插入失败");

    // 尝试修改主键 id: 1 -> 999
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"id": 999}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });
    match result {
        Ok(resp) => {
            println!("update id 成功 status={}", resp.status);
            // 检查旧id和新id
            let old = get(&db, 1);
            let new = get(&db, 999);
            println!("id=1: {:?}, id=999: {:?}", old, new);
            // 若旧id还在且新id也有，说明索引不一致（重复）
            if old.is_some() && new.is_some() {
                println!("BUG: update id 导致数据重复（索引不一致）");
            }
        }
        Err(e) => println!("update id 报错（可接受）: {}", e),
    }
}

/// update 修改主键到已存在的值
#[test]
fn update_pk_to_existing() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        ..Default::default()
    })
    .expect("插入1失败");
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 2, "v": 200}),
        ..Default::default()
    })
    .expect("插入2失败");

    // 把 id=1 改成 id=2（已存在）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"id": 2}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });
    match result {
        Ok(_) => {
            // 验证数据一致性
            let v2 = get(&db, 2);
            let count = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "t".to_string(),
                    ..Default::default()
                })
                .map(|r| r.data.len())
                .unwrap_or(0);
            println!("update id=1→2 后: id=2.v={:?}, 总行数={}", v2, count);
            if count != 2 {
                println!("异常: 总行数变了（期望2）");
            }
        }
        Err(e) => println!("update到已存在id报错（可接受）: {}", e),
    }
}

/// update 设置与原值相同的值（幂等）
#[test]
fn update_same_value_idempotent() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        ..Default::default()
    })
    .expect("插入失败");

    // update 成相同的值
    for _ in 0..5 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "t".to_string(),
            data: json!({"v": 100}),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("update失败");
    }

    assert_eq!(get(&db, 1), Some(100), "幂等update后值应不变");
    let count = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            ..Default::default()
        })
        .map(|r| r.data.len())
        .unwrap_or(0);
    assert_eq!(count, 1, "幂等update不应增加行数");
}

/// update 多个字段
#[test]
fn update_multiple_fields() {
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
                name: "a".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "b".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "a": 1, "b": "x", "c": 1.5}),
        ..Default::default()
    })
    .expect("插入失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"a": 2, "b": "y", "c": 2.5}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("update失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let row = resp.data.first().unwrap();
    assert_eq!(row.get("a").and_then(|v| v.as_i64()), Some(2));
    assert_eq!(row.get("b").and_then(|v| v.as_str()), Some("y"));
    assert_eq!(row.get("c").and_then(|v| v.as_f64()), Some(2.5));
}
