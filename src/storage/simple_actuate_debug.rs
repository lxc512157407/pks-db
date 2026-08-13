//! Simple debug to see actuate responses after bug fix
use crate::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

// BATCH3 处置：调试辅助文件，保留（#[ignore] 不参与常规测试，仅手动调试时运行）
#[test]
#[ignore]
fn simple_debug() {
    println!("\n=== After Bug Fix - Testing Actuate Responses ===\n");

    // Test 1: Empty target
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: json!({
            "action_type": "trigger",
            "target": "",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(r) => println!(
            "Empty target: status={}, error={:?}, data={:?}",
            r.status,
            r.error,
            r.data.get(0)
        ),
        Err(e) => println!("Empty target error: '{}'", e.to_string()),
    }

    // Test 2: Semicolon in target
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "safe_script; rm -rf /",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(r) => println!("Semicolon target: status={}, error={:?}", r.status, r.error),
        Err(e) => println!("Semicolon error: '{}'", e.to_string()),
    }

    // Test 3: Localhost webhook
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: json!({
            "action_type": "webhook",
            "target": "http://localhost/admin",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(r) => println!(
            "Localhost webhook: status={}, error={:?}",
            r.status, r.error
        ),
        Err(e) => println!("Localhost error: '{}'", e.to_string()),
    }

    // Test 4: Dangerous script name
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "rm",
            "payload": {}
        }),
        ..Default::default()
    };
    match db.execute(&req) {
        Ok(r) => println!("Dangerous 'rm': status={}, error={:?}", r.status, r.error),
        Err(e) => println!("'rm' error: '{}'", e.to_string()),
    }
}
