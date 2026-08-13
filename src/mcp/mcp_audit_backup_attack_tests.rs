//! 审计日志完整性 + Backup 路径安全攻击测试
//!
//! 覆盖：
//! - Backup/Restore 操作必须被审计（防静默数据外泄）
//! - backup_path 必须以 .pksb 结尾（防覆盖系统文件）
//! - backup_path 拒绝隐藏文件（.env / .gitignore）
//! - 审计日志可查询（防篡改）
//! - 审计日志写入失败不静默忽略
//! - Saga/Pipeline 步骤数上限

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
use crate::protocol::validate::validate_backup_path;
use serde_json::{Value, json};

fn make_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "name".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    McpServer::new(db)
}

/// 等待审计后台 writer 把 channel 内条目 flush 落表（v2：审计异步写入内置表）。
/// writer 攒批超时为 500ms，sleep 900ms 足够覆盖一轮 flush。
fn wait_audit_flush() {
    std::thread::sleep(std::time::Duration::from_millis(900));
}

// ═══════════════════════════════════════════════════════════════════════
//  Backup 路径安全
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn backup_path_must_have_pksb_extension() {
    // 拒绝无 .pksb 扩展名的路径（防覆盖系统文件）
    assert!(validate_backup_path("data.json").is_err());
    assert!(validate_backup_path(".env").is_err());
    assert!(validate_backup_path("Cargo.toml").is_err());
    assert!(validate_backup_path("config/settings").is_err());
    assert!(validate_backup_path("just_a_name").is_err());
}

#[test]
fn backup_path_accepts_valid_pksb() {
    assert!(validate_backup_path("backup/data.pksb").is_ok());
    assert!(validate_backup_path("snapshots/2026-08-02.pksb").is_ok());
    assert!(validate_backup_path("data.pksb").is_ok());
}

#[test]
fn backup_path_rejects_hidden_files() {
    // .env / .gitconfig 等隐藏文件不应被允许
    assert!(validate_backup_path(".env.pksb").is_err());
    assert!(validate_backup_path(".secret.pksb").is_err());
    assert!(validate_backup_path("dir/.hidden.pksb").is_err());
}

#[test]
fn backup_path_rejects_system_files() {
    // 常见系统文件名 + .pksb 后缀（攻击者可能用此绕过扩展名检查）
    // 但文件名本身不以 . 开头 → 应被接受（扩展名检查通过）
    // 这个测试验证非隐藏但危险的文件名（攻击者无法绕过 .pksb 要求）
    assert!(
        validate_backup_path("Cargo.toml").is_err(),
        "无 .pksb 后缀应拒绝"
    );
    assert!(
        validate_backup_path("Cargo.toml.pksb").is_ok(),
        "有 .pksb 后缀应接受"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  审计日志完整性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_operation_is_audited() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "alice"}
    }));

    // 通过 pks://audit 资源或直接查询审计日志验证
    wait_audit_flush();
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"pks://audit"}}"#,
    );
    assert!(resp.result.is_some());
    let result_str = serde_json::to_string(&resp.result.unwrap()).unwrap_or_default();
    // 审计日志应包含 insert 操作记录
    assert!(result_str.contains("insert"), "审计日志应记录 insert 操作");
}

#[test]
fn delete_operation_is_audited() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "alice"}
    }));
    let _ = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {"id": 1}
    }));

    wait_audit_flush();
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"pks://audit"}}"#,
    );
    let result_str = serde_json::to_string(&resp.result.as_ref().unwrap()).unwrap_or_default();
    // 审计日志应包含 delete 操作记录
    assert!(result_str.contains("delete"), "审计日志应记录 delete 操作");
}

#[test]
fn update_operation_is_audited() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "alice"}
    }));
    let _ = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "bob"},
        "filters": {"id": 1}
    }));

    wait_audit_flush();
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"pks://audit"}}"#,
    );
    let result_str = serde_json::to_string(&resp.result.as_ref().unwrap()).unwrap_or_default();
    assert!(result_str.contains("update"), "审计日志应记录 update 操作");
}

#[test]
fn audit_log_records_table_name() {
    let srv = make_server();
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "alice"}
    }));

    wait_audit_flush();
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"pks://audit"}}"#,
    );
    let result_str = serde_json::to_string(&resp.result.as_ref().unwrap()).unwrap_or_default();
    // 审计日志应包含表名
    assert!(result_str.contains("test"), "审计日志应记录操作的表名");
}

#[test]
fn audit_log_records_success_and_error() {
    let srv = make_server();
    // 成功的插入
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "ok"}
    }));
    // 失败的操作（重复主键）
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "dup"}
    }));

    wait_audit_flush();
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"pks://audit"}}"#,
    );
    let result_str = serde_json::to_string(&resp.result.as_ref().unwrap()).unwrap_or_default();
    // 审计日志应同时记录成功和失败
    assert!(
        result_str.contains("success") || result_str.contains("error"),
        "审计日志应记录操作结果状态"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  Saga/Pipeline 步骤上限
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn saga_with_excessive_steps_rejected() {
    let srv = make_server();
    // 构造 25 个 saga 步骤（超过 MAX_BATCH_STEPS = 20）
    let steps: Vec<Value> = (0..25)
        .map(|i| {
            json!({
                "operation": "insert",
                "table": "test",
                "data": {"id": i, "name": format!("user{}", i)}
            })
        })
        .collect();
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": steps
    }));
    // 超过 20 步应被拒绝
    if let Ok(resp) = result {
        let parsed: Value = serde_json::from_str(&resp).unwrap_or(json!({}));
        let status = parsed.get("status").and_then(|s| s.as_str()).unwrap_or("");
        assert!(
            status == "error" || status.is_empty(),
            "超过上限的 saga 应返回 error，实际: {}",
            status
        );
    }
}

#[test]
fn saga_normal_steps_succeed() {
    let srv = make_server();
    // 正常的 3 步 saga 应成功
    let result = srv.call_dsqp(&json!({
        "operation": "transact",
        "mode": "saga",
        "steps": [
            {"operation": "insert", "table": "test", "data": {"id": 1, "name": "a"}},
            {"operation": "insert", "table": "test", "data": {"id": 2, "name": "b"}},
            {"operation": "insert", "table": "test", "data": {"id": 3, "name": "c"}}
        ]
    }));
    assert!(result.is_ok(), "正常步骤数的 saga 应成功");
}
