//! Bug verification: Actuate operations bypass validation when table doesn't exist
use crate::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn verify_actuate_bug_with_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();

    // Test 1: Actuate with non-existent table
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "nonexistent_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "rm -rf /",  // DANGEROUS but validation won't run!
            "payload": {}
        }),
        ..Default::default()
    };

    match db.execute(&req) {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // BUG: We get "表不存在" instead of "非法字符"
            // This proves validation is bypassed!
            assert!(
                error_msg.contains("表不存在"),
                "Should fail with table error (validation bypassed), got: {}",
                error_msg
            );
            println!(
                "BUG CONFIRMED: Error is '{}', not security validation",
                error_msg
            );
        }
    }
}

#[test]
fn verify_actuate_works_with_existing_table() {
    let db = PksDb::open_memory().unwrap();

    // First create a table by inserting into it (auto-creates)
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_table".to_string(),
        data: json!([{"id": 1}]),
        ..Default::default()
    };
    db.execute(&insert_req).unwrap();

    // Now test actuate with the existing table
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "rm -rf /",  // DANGEROUS
            "payload": {}
        }),
        ..Default::default()
    };

    match db.execute(&req) {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // With existing table, validation DOES run
            assert!(
                error_msg.contains("非法字符") || error_msg.contains("危险"),
                "Should fail with security validation, got: {}",
                error_msg
            );
            println!("GOOD: With existing table, error is '{}'", error_msg);
        }
    }
}
