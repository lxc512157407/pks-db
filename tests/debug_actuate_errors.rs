//! Quick diagnostic to see actual error messages
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

fn main() {
    println!("=== Testing empty target ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "trigger",
            "target": "",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(_) => println!("UNEXPECTED SUCCESS"),
        Err(e) => println!("Error: '{}'", e.to_string()),
    }

    println!("\n=== Testing semicolon in target ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "safe_script; rm -rf /",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(_) => println!("UNEXPECTED SUCCESS"),
        Err(e) => println!("Error: '{}'", e.to_string()),
    }

    println!("\n=== Testing localhost webhook ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "webhook",
            "target": "http://localhost/admin",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(_) => println!("UNEXPECTED SUCCESS"),
        Err(e) => println!("Error: '{}'", e.to_string()),
    }

    println!("\n=== Testing valid notify ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "notify",
            "target": "email",
            "payload": {"message": "test"}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(r) => println!("Success: {:?}", r.status),
        Err(e) => println!("Error: '{}'", e.to_string()),
    }
}
