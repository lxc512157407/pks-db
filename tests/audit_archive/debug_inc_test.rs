//! 调试 $inc 单次操作
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn debug_single_inc() {
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "counter".to_string(),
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

    // 初始值
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "counter".to_string(),
        data: json!({"id": 1, "count": 5}),
        ..Default::default()
    })
    .expect("初始插入失败");

    // 查询初始值
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    println!("初始值: {:?}", resp.data);

    // 单次 $inc
    let update_resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "counter".to_string(),
            data: json!({"count": {"$inc": 1}}),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("更新失败");
    println!(
        "更新响应: status={}, total={:?}",
        update_resp.status, update_resp.total
    );

    // 查询更新后值
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    println!("$inc 1 后: {:?}", resp.data);

    // 再 $inc 一次
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "counter".to_string(),
        data: json!({"count": {"$inc": 1}}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("更新失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    println!("$inc 1 两次后: {:?}", resp.data);
}
