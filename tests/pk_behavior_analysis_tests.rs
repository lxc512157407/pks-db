//! 主键行为分析测试 — 确认insert是auto-increment模式

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

fn setup_db() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "users".to_string(),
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
                name: "name".to_string(),
                field_type: pks_db::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    db
}

fn make_insert(data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data,
        ..Default::default()
    }
}

fn make_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        ..Default::default()
    }
}

#[test]
fn analyze_insert_pk_override_behavior() {
    let db = setup_db();

    // 用户指定 id=100
    let _ = db.execute(&make_insert(json!({"id": 100, "name": "Alice"})));

    let resp = db.execute(&make_select()).unwrap();
    println!("用户指定id=100, 实际存储: {:?}", resp.data);

    // 检查实际存储的id是什么
    if let Some(row) = resp.data.first() {
        let actual_id = row.get("id");
        println!("实际存储的id: {:?}", actual_id);
        // 如果是auto-increment, id应该是0而不是100
    }
}

#[test]
fn analyze_two_inserts_different_user_ids() {
    let db = setup_db();

    let _ = db.execute(&make_insert(json!({"id": 100, "name": "Alice"})));
    let _ = db.execute(&make_insert(json!({"id": 100, "name": "Bob"})));

    let resp = db.execute(&make_select()).unwrap();
    println!("两次插入id=100, 结果: {:?}", resp.data);
    println!("记录数: {}", resp.data.len());
}

#[test]
fn upsert_handles_pk_conflict() {
    let db = setup_db();

    // 使用upsert而非insert
    let req1 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "users".to_string(),
        data: json!({"id": 100, "name": "Alice"}),
        ..Default::default()
    };
    let _ = db.execute(&req1);

    let req2 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "users".to_string(),
        data: json!({"id": 100, "name": "Bob"}),
        ..Default::default()
    };
    let _ = db.execute(&req2);

    let resp = db.execute(&make_select()).unwrap();
    println!("upsert两次id=100, 结果: {:?}", resp.data);
    println!("记录数: {}", resp.data.len());
}
