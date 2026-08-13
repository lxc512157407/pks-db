//! Bug verification: Actuate operations bypass validation when table doesn't exist
use crate::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn verify_actuate_bug_with_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();

    // Test: Actuate with non-existent table and dangerous target.
    // With confirm: "yes", check_dangerous_confirm passes through.
    // Then validate_actuate_target("rm -rf /") runs — '/' is NOT in FORBIDDEN_CHARS,
    // but execute_script applies a strict whitelist [a-zA-Z0-9_-], so "rm -rf /" is rejected.
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "nonexistent_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "rm -rf /",  // DANGEROUS
            "payload": {},
        }),
        confirm: Some("yes".to_string()), // bypass check_dangerous_confirm
        ..Default::default()
    };

    match db.execute(&req) {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // Actuate skips table verification, so we should hit script validation,
            // NOT "表不存在".
            assert!(
                error_msg.contains("非法字符") || error_msg.contains("脚本名称"),
                "Should fail with security validation (table check skipped for Actuate), got: {}",
                error_msg
            );
            println!(
                "GOOD: Actuate on nonexistent table correctly rejected by script validation: {}",
                error_msg
            );
        }
    }
}

#[test]
fn verify_actuate_works_with_existing_table() {
    let db = PksDb::open_memory().unwrap();

    // Create table explicitly (Insert no longer auto-creates tables)
    db.create_table(EntityDef {
        table_name: "test_table".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();

    // Now test actuate with the existing table and dangerous target.
    // confirm: "yes" bypasses check_dangerous_confirm.
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "rm -rf /",  // DANGEROUS
            "payload": {},
        }),
        confirm: Some("yes".to_string()), // bypass check_dangerous_confirm
        ..Default::default()
    };

    match db.execute(&req) {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // With existing table, validation DOES run and reject dangerous script name
            assert!(
                error_msg.contains("非法字符")
                    || error_msg.contains("危险")
                    || error_msg.contains("脚本名称"),
                "Should fail with security validation, got: {}",
                error_msg
            );
            println!("GOOD: With existing table, error is '{}'", error_msg);
        }
    }
}
