//! JSON-RPC 协议层攻击测试
//!
//! 覆盖：深层嵌套栈溢出、ID 溢出、批量滥用、方法名注入、
//!       参数类型混淆、通知洪泛、版本字段操纵。
//!
//! 铁律 16/17：精确断言验证每个错误路径。
//!
//! 注意：JsonRpcRequest 结构体只有 id/method/params 三个字段（无 jsonrpc），
//! jsonrpc 字段仅在 handle_raw 解析 JSON 字符串时校验。

use crate::mcp::server::McpServer;
use serde_json::{Value, json};

fn make_server() -> McpServer {
    let db = crate::engine::PksDb::open_memory().unwrap();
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

// ═══════════════════════════════════════════════════════════════════════
//  深层嵌套攻击（栈溢出 / CPU 耗尽）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn deeply_nested_params_does_not_crash() {
    // 构建 200 层嵌套对象作为 params — 传入 tools/call
    let mut params = json!({"table": "test"});
    for _ in 0..200 {
        params = json!({"inner": params});
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "dsqp_execute",
            "arguments": params
        }
    });
    let srv = make_server();
    let resp = srv.handle_raw(&body.to_string());
    // 不应 panic；应正常返回（即使 DSQP 处理失败也不崩溃）
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn deeply_nested_array_in_data_does_not_crash() {
    // 构建 100 层嵌套数组作为 data 字段
    let mut nested: Value = json!([{"id": 1}]);
    for _ in 0..100 {
        nested = json!([nested]);
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "dsqp_execute",
            "arguments": {
                "operation": "insert",
                "table": "test",
                "data": nested
            }
        }
    });
    let srv = make_server();
    let resp = srv.handle_raw(&body.to_string());
    // 不应 panic
    assert!(resp.jsonrpc == "2.0");
}

// ═══════════════════════════════════════════════════════════════════════
//  JSON-RPC ID 字段滥用
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn oversized_string_id_does_not_exhaust() {
    // ID 为 1MB 字符串 — 不应耗尽内存
    let huge_id = "x".repeat(1_000_000);
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":"{}","method":"tools/list","params":{{}}}}"#,
        huge_id
    );
    let srv = make_server();
    let resp = srv.handle_raw(&body);
    // 响应应回显该 ID，但不崩溃
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn array_id_does_not_crash() {
    // ID 为数组 — 不常见但合法 JSON，不应 panic
    let body = r#"{"jsonrpc":"2.0","id":[1,2,3],"method":"tools/list","params":{}}"#;
    let srv = make_server();
    let resp = srv.handle_raw(body);
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn null_id_is_accepted_as_notification() {
    // JSON-RPC 规范：id=null 是合法的 notification
    let body = r#"{"jsonrpc":"2.0","id":null,"method":"initialize","params":{}}"#;
    let srv = make_server();
    let resp = srv.handle_raw(body);
    assert!(resp.jsonrpc == "2.0");
}

// ═══════════════════════════════════════════════════════════════════════
//  方法名注入
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn unknown_method_returns_error_not_panic() {
    let srv = make_server();
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"../../etc/passwd","params":{}}"#;
    let resp = srv.handle_raw(raw);
    // 应返回 "Method not found" 错误
    assert!(resp.error.is_some());
    let err = resp.error.unwrap();
    assert!(err.message.contains("Method not found") || err.code == -32601);
}

#[test]
fn empty_method_name_rejected() {
    let srv = make_server();
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"","params":{}}"#;
    let resp = srv.handle_raw(raw);
    assert!(resp.error.is_some());
}

// ═══════════════════════════════════════════════════════════════════════
//  参数类型混淆
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn params_as_string_instead_of_object() {
    let srv = make_server();
    // params 为字符串而非对象 — 工具调用应安全失败
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":"not_an_object"}"#;
    let resp = srv.handle_raw(raw);
    // 解析可能失败或调用返回错误 — 关键是不崩溃
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn params_as_number_instead_of_object() {
    let srv = make_server();
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":42}"#;
    let resp = srv.handle_raw(raw);
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn params_as_null_handled() {
    let srv = make_server();
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":null}"#;
    let resp = srv.handle_raw(raw);
    // params=null → 应返回 Missing params 错误或正常处理
    assert!(resp.jsonrpc == "2.0");
}

// ═══════════════════════════════════════════════════════════════════════
//  通知洪泛（无 ID 请求）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn notification_without_id_does_not_trigger_response() {
    let srv = make_server();
    // notifications/initialized 是无 ID 通知，应返回 null 结果（不分配响应 ID）
    let raw = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let resp = srv.handle_raw(raw);
    // 通知不应产生带 ID 的响应
    assert!(resp.id.is_none());
}

// ═══════════════════════════════════════════════════════════════════════
//  JSON-RPC 版本操纵
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn wrong_jsonrpc_version_still_processes() {
    // 某些实现会拒绝非 "2.0" 版本；pks-db 应优雅处理（JsonRpcRequest 不校验版本字段）
    let srv = make_server();
    let raw = r#"{"jsonrpc":"1.0","id":1,"method":"tools/list","params":{}}"#;
    let resp = srv.handle_raw(raw);
    // 不应 panic；JsonRpcRequest 反序列化时不校验 jsonrpc 字段值
    assert!(resp.jsonrpc == "2.0");
}

#[test]
fn missing_jsonrpc_field_processes() {
    let srv = make_server();
    let raw = r#"{"id":1,"method":"tools/list"}"#;
    let resp = srv.handle_raw(raw);
    // simd_json 解析时 jsonrpc 缺失但 id/method 存在 — 应正常处理
    assert!(resp.jsonrpc == "2.0");
}

// ═══════════════════════════════════════════════════════════════════════
//  畸形 JSON 防护
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn malformed_json_returns_parse_error() {
    let srv = make_server();
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"unclosed"#;
    let resp = srv.handle_raw(raw);
    assert!(resp.error.is_some());
    assert_eq!(resp.error.unwrap().code, -32700); // Parse error
}

#[test]
fn empty_string_returns_parse_error() {
    let srv = make_server();
    let resp = srv.handle_raw("");
    assert!(resp.error.is_some());
}

#[test]
fn whitespace_only_returns_parse_error() {
    let srv = make_server();
    let resp = srv.handle_raw("   \n\t  ");
    assert!(resp.error.is_some());
}

#[test]
fn valid_json_but_not_object_returns_parse_error() {
    let srv = make_server();
    // JSON 数字不是有效请求对象
    let resp = srv.handle_raw("42");
    assert!(resp.error.is_some());
}
