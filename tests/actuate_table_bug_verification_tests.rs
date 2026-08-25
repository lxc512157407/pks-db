//! Bug verification: Actuate operations bypass validation when table doesn't exist
use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn verify_actuate_bug_with_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();

    // Test: Actuate with non-existent table and dangerous target.
    // With confirm: "yes", check_dangerous_confirm passes through.
    // Then validate_actuate_target("rm -rf /") runs — execute_script applies
    // a strict whitelist [a-zA-Z0-9_-] (actuate.rs B73), so "rm -rf /" is rejected.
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

    // 权限闸门先于表检查（fail-closed）——需 super_admin scope 才能走到脚本校验
    let result = scope_with_auth_sync(Some(Principal::super_admin("actuate-test")), None, || {
        db.execute(&req)
    });
    match result {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // Actuate skips table verification, so we should hit script validation,
            // NOT "table not found".
            assert!(
                error_msg.contains("illegal characters"),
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

    // 权限闸门先于表检查（fail-closed）——需 super_admin scope 才能走到脚本校验
    let result = scope_with_auth_sync(Some(Principal::super_admin("actuate-test")), None, || {
        db.execute(&req)
    });
    match result {
        Ok(_) => panic!("UNEXPECTED: dangerous script succeeded"),
        Err(e) => {
            let error_msg = e.to_string();
            // With existing table, validation DOES run and reject dangerous script name
            assert!(
                error_msg.contains("illegal characters")
                    || error_msg.contains("dangerous script")
                    || error_msg.contains("sandbox"),
                "Should fail with security validation, got: {}",
                error_msg
            );
            println!("GOOD: With existing table, error is '{}'", error_msg);
        }
    }
}
