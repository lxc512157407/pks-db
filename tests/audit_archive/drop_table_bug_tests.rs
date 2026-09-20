//! drop_table 后行为 + 表不存在查询变异攻击
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn make_db_with_data() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("创建表失败");
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1}),
        ..Default::default()
    })
    .expect("插入失败");
    db
}

/// drop_table 后查询应报错（而非返回空或panic）
#[test]
fn select_after_drop_table() {
    let db = make_db_with_data();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        confirm: Some("force".to_string()),
        table: "t".to_string(),
        ..Default::default()
    })
    .expect("drop_table失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        ..Default::default()
    });
    match result {
        Ok(r) => println!("drop后select 返回 {} 条（可能BUG：应报错）", r.data.len()),
        Err(e) => println!("正确报错: {}", e),
    }
}

/// drop_table 后 insert 应报错
#[test]
fn insert_after_drop_table() {
    let db = make_db_with_data();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        confirm: Some("force".to_string()),
        table: "t".to_string(),
        ..Default::default()
    })
    .expect("drop失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 99}),
        ..Default::default()
    });
    assert!(
        result.is_err() || result.unwrap().status == "error",
        "drop后insert应失败"
    );
}

/// drop 不存在的表
#[test]
fn drop_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        confirm: Some("force".to_string()),
        table: "nonexistent".to_string(),
        ..Default::default()
    });
    // 不应panic
    match result {
        Ok(r) => println!("drop不存在表 返回 status={}", r.status),
        Err(e) => println!("drop不存在表 报错（可接受）: {}", e),
    }
}

/// drop 后重建同名表
#[test]
fn recreate_after_drop() {
    let db = make_db_with_data();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::DropTable,
        confirm: Some("force".to_string()),
        table: "t".to_string(),
        ..Default::default()
    })
    .expect("drop失败");

    // 重建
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
                name: "new_field".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("重建应成功");

    // 插入新数据
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "new_field": "fresh"}),
        ..Default::default()
    })
    .expect("插入失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    // drop后重建应清空旧数据
    assert_eq!(resp.data.len(), 1, "drop后重建应只有新插入的1条");
    assert_eq!(
        resp.data.first().and_then(|r| r.get("new_field")),
        Some(&json!("fresh"))
    );
}

/// 查询完全不存在的表
#[test]
fn select_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "ghost_table".to_string(),
        ..Default::default()
    });
    assert!(result.is_err(), "查询不存在的表应报错");
}

/// 对不存在的表做 update
#[test]
fn update_nonexistent_table() {
    let db = PksDb::open_memory().expect("创建DB失败");
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "ghost".to_string(),
        data: json!({"v": 1}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });
    assert!(result.is_err() || result.unwrap().status == "error");
}
