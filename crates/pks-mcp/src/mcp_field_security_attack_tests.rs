//! 字段安全（脱敏/隐藏）与投影安全攻击测试
//!
//! DSQP 为 AI 安全执行设计的核心能力之一：敏感字段自动脱敏、隐藏字段不回显。
//! 这些测试验证攻击者无法通过各种查询路径绕过字段安全策略。
//!
//! 覆盖攻击向量：
//! - select 指定敏感字段名 → 应被掩码
//! - select 指定隐藏字段名 → 应被移除
//! - PK 点查 → 敏感字段仍脱敏
//! - GSI 查询 → 敏感字段仍脱敏
//! - $or/$and 复合查询 → 敏感字段仍脱敏
//! - update 指定 sensitive 列表 → 动态隐藏
//! - 全表扫描 → 敏感字段仍脱敏

use crate::engine::PksDb;
use crate::mcp::server::McpServer;
use serde_json::{Value, json};

/// 构造带 hidden + sensitive 字段的表
fn make_secure_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "accounts".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "username".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                indexed: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "password".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                hidden: true, // 完全不回显
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "phone".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                sensitive: true, // 脱敏掩码
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "email".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let srv = McpServer::new(db);
    // 插入测试数据
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "accounts",
        "data": {
            "id": 1,
            "username": "admin",
            "password": "super_secret_hash_12345",
            "phone": "13812345678",
            "email": "admin@example.com"
        }
    }));
    let _ = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "accounts",
        "data": {
            "id": 2,
            "username": "user",
            "password": "user_hash_67890",
            "phone": "13987654321",
            "email": "user@example.com"
        }
    }));
    srv
}

/// 提取第一行数据
fn first_row(result: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(result).unwrap_or(json!({}));
    parsed
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .cloned()
}

// ═══════════════════════════════════════════════════════════════════════
//  hidden 字段：攻击者无法通过任何路径获取
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn hidden_field_not_returned_in_full_scan() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts"
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    // password 字段不应出现在结果中
    assert!(row.get("password").is_none(), "hidden 字段不应回显");
}

#[test]
fn hidden_field_not_returned_via_pk_lookup() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "filters": {"id": 1}
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    assert!(row.get("password").is_none(), "PK 点查不应泄露 hidden 字段");
}

#[test]
fn hidden_field_not_returned_even_when_explicitly_selected() {
    let srv = make_secure_server();
    // 攻击者显式 select password — 应被移除
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "select": ["id", "password"]
        }))
        .unwrap();
    // 即使投影只选了 id 和 password，password 也应被安全策略移除
    let parsed: Value = serde_json::from_str(&result).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        for row in data {
            assert!(
                row.get("password").is_none(),
                "显式 select hidden 字段应被拒绝"
            );
        }
    }
}

#[test]
fn hidden_field_not_returned_in_compound_query() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "filters": {"$or": [{"id": 1}, {"id": 2}]}
        }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&result).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        for row in data {
            assert!(
                row.get("password").is_none(),
                "复合查询不应泄露 hidden 字段"
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  sensitive 字段：攻击者只能看到掩码值
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn sensitive_field_masked_in_full_scan() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts"
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    if let Some(phone) = row.get("phone").and_then(|v| v.as_str()) {
        // 原始值 13812345678 → 掩码 138****5678
        assert!(
            phone.contains("****"),
            "sensitive 字段应被掩码，实际: {}",
            phone
        );
        assert!(!phone.contains("1234"), "掩码不应泄露中间 4 位");
    }
}

#[test]
fn sensitive_field_masked_via_pk_lookup() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "filters": {"id": 1}
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    if let Some(phone) = row.get("phone").and_then(|v| v.as_str()) {
        assert!(phone.contains("****"), "PK 点查的 sensitive 字段也应掩码");
    }
}

#[test]
fn sensitive_field_masked_when_explicitly_selected() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "select": ["id", "phone"]
        }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&result).unwrap_or(json!({}));
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        for row in data {
            if let Some(phone) = row.get("phone").and_then(|v| v.as_str()) {
                assert!(phone.contains("****"), "显式 select sensitive 字段应掩码");
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  请求层 sensitive：动态隐藏任意字段
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn request_level_sensitive_hides_field() {
    let srv = make_secure_server();
    // 通过 sensitive 参数动态隐藏 email（即使 schema 没标记）
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "sensitive": ["email"]
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    assert!(
        row.get("email").is_none(),
        "请求层 sensitive 应隐藏指定字段"
    );
    // password 仍隐藏（schema 级）
    assert!(row.get("password").is_none());
}

// ═══════════════════════════════════════════════════════════════════════
//  非敏感字段正常返回（确保安全策略不过度过滤）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn normal_fields_not_affected_by_security() {
    let srv = make_secure_server();
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "filters": {"id": 1}
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    assert_eq!(row.get("id").and_then(|v| v.as_i64()), Some(1));
    assert_eq!(row.get("username").and_then(|v| v.as_str()), Some("admin"));
    assert_eq!(
        row.get("email").and_then(|v| v.as_str()),
        Some("admin@example.com")
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  update 不绕过安全（写入的敏感数据后续查询仍被保护）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn update_sensitive_field_then_query_masks_it() {
    let srv = make_secure_server();
    // 更新 phone 为新值
    let _ = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "accounts",
        "data": {"phone": "11122223333"},
        "filters": {"id": 1}
    }));
    // 查询时仍应掩码
    let result = srv
        .call_dsqp(&json!({
            "operation": "query",
            "table": "accounts",
            "filters": {"id": 1}
        }))
        .unwrap();
    let row = first_row(&result).expect("应有数据");
    if let Some(phone) = row.get("phone").and_then(|v| v.as_str()) {
        assert!(phone.contains("****"), "更新后的 sensitive 字段仍应掩码");
        assert!(!phone.contains("2222"), "掩码不应泄露新值的中间 4 位");
    }
}
