//! Bug验证测试
//!
//! 用于验证发现的bug并准备修复

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn verify_bug2_update_nonexistent_record() {
    // 验证Bug #2: UPDATE不存在记录时返回成功的问题
    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
        table_name: "test_users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(user_entity).expect("create table failed");

    // 插入一条记录
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_users".to_string(),
        data: json!({
            "id": 1,
            "name": "test_user"
        }),
        ..Default::default()
    };

    let insert_result = db.execute(&insert);
    println!("Insert result: {:?}", insert_result);
    assert!(insert_result.is_ok(), "Insert should succeed");

    // 尝试UPDATE不存在的记录
    let update_nonexistent = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test_users".to_string(),
        filters: HashMap::from([("test_users".to_string(), json!({"id": 999}))]),
        data: json!({"name": "should_not_exist"}),
        ..Default::default()
    };

    let update_result = db.execute(&update_nonexistent);
    println!("Update nonexistent record result: {:?}", update_result);

    // 验证：UPDATE不存在的记录应该返回错误状态
    assert!(update_result.is_ok(), "UPDATE should return Ok response");
    let response = update_result.unwrap();
    assert_eq!(
        response.status, "error",
        "UPDATE nonexistent record should return error status"
    );
    assert!(response.error.is_some(), "Should have error message");
    assert_eq!(response.total, Some(0), "Should affect 0 rows");

    // 验证：查询应该确认记录确实不存在
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_users".to_string(),
        filters: HashMap::from([("test_users".to_string(), json!({"id": 999}))]),
        ..Default::default()
    };

    let select_result = db.execute(&select);
    println!("Select nonexistent record result: {:?}", select_result);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.total, Some(0), "No records should be found");
}
