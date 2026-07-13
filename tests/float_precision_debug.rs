//! 浮点数精度调试测试

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn debug_float_precision() {
    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
        table_name: "float_test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "balance".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(user_entity).expect("create table failed");

    // 插入初始值0.1
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "float_test".to_string(),
        data: json!({
            "id": 1,
            "balance": 0.1
        }),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    println!("Initial balance: 0.1");

    // 执行10次累加UPDATE，每次加0.1
    for i in 1..=10 {
        let update = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "float_test".to_string(),
            filters: HashMap::from([("float_test".to_string(), json!({"id": 1}))]),
            data: json!({"balance": 0.1}),
            ..Default::default()
        };
        db.execute(&update).expect(&format!("update {} failed", i));
        println!("After {}th update, added 0.1", i);
    }

    // 查询最终值
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "float_test".to_string(),
        filters: HashMap::from([("float_test".to_string(), json!({"id": 1}))]),
        ..Default::default()
    };

    let result = db.execute(&select).expect("select failed");
    println!("Final result: {:?}", result);

    if let Some(first_row) = result.data.first() {
        if let Some(balance) = first_row.get("balance") {
            if let Some(balance_value) = balance.as_f64() {
                println!("Final balance value: {}", balance_value);
                println!("Expected value: 1.1");
                println!("Difference: {}", (balance_value - 1.1).abs());
            }
        }
    }
}
