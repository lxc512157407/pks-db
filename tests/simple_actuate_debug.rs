//! Actuate 安全行为调试脚本（手动调试用，CI 跳过）。
//!
//! --- 审计处置（保留 + #[ignore]，非删除）---
//! 第三批审核报告原列为"调试文件残留"。经 Code Review 确认：
//! 这不是"测试"，是"临时草稿"——包含有价值的 actuate 安全探测用例
//! （空 target / 分号注入 / localhost webhook / 危险命令名）。
//! 保留供本地手动调试，加 #[ignore] 跳过 CI；如需正式回归测试，
//! 应将断言补全后移入 tests/ 正式测试文件。

#[test]
#[ignore = "Manual debug only — actuate 安全探测，本地手动运行，CI 跳过"]
fn simple_debug() {
    println!("\n=== After Bug Fix - Testing Actuate Responses ===\n");

    // Test 1: Empty target
    let db = pks_db::PksDb::open_memory().unwrap();
    let req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: serde_json::json!({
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

    // Test 2: Semicolon in target (injection attempt)
    let db = pks_db::PksDb::open_memory().unwrap();
    let req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: serde_json::json!({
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

    // Test 3: Localhost webhook (SSRF attempt)
    let db = pks_db::PksDb::open_memory().unwrap();
    let req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: serde_json::json!({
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
    let db = pks_db::PksDb::open_memory().unwrap();
    let req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Actuate,
        table: "any_table".to_string(),
        data: serde_json::json!({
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
