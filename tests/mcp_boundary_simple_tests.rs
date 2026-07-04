//! MCP 模块边界异常值测试 — 简化版（避免proptest复杂性问题）
//!
//! 测试目标：通过边界值测试发现 MCP 模块的漏洞
//! 覆盖范围：
//!   - rstest 参数化边界测试
//!   - 错误路径深度断言
//!   - 极值输入测试
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::mcp::server::{JsonRpcRequest, McpServer};
use pks_db::mcp::server::jsonrpc::{success, error};
use pks_db::engine::PksDb;
use pks_db::entity::EntityDef;
use pks_db::entity::field::FieldType;
use serde_json::{json, Value};
use rstest::rstest;

/// 创建测试数据库实例
fn setup_test_db() -> PksDb {
    pks_db::memory_db().expect("内存数据库应可创建")
}

/// 创建测试表
fn setup_test_table(db: &PksDb) {
    let entity_def = EntityDef {
        table_name: "users".to_string(),
        fields: vec![
            pks_db::entity::field::FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::field::FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity_def).unwrap();
}

// ============================================================================
// rstest 参数化边界测试
// ============================================================================

/// rstest 边界测试：JSON-RPC 请求 ID 边界值
#[rstest]
#[case(None, "null ID")]
#[case(Some(json!(0)), "zero ID")]
#[case(Some(json!(-1)), "negative ID")]
#[case(Some(json!(1)), "positive ID")]
#[case(Some(json!(i64::MAX)), "max i64 ID")]
#[case(Some(json!(i64::MIN)), "min i64 ID")]
#[case(Some(json!("")), "empty string ID")]
#[case(Some(json!("test")), "normal string ID")]
fn test_jsonrpc_request_id_boundary(
    #[case] id: Option<Value>,
    #[case] _description: &str
) {
    let server = McpServer::new(setup_test_db());
    let id_clone = id.clone();

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": id_clone,
        "method": "initialize",
        "params": {}
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());

    // 不变量：响应的 ID 应该与请求的 ID 匹配
    assert_eq!(response.id, id, "响应 ID 应该与请求 ID 匹配");
}

/// rstest 边界测试：method 名称边界值
#[rstest]
#[case("", "empty method")]
#[case("a", "single char method")]
#[case("正常方法名", "unicode method")]
#[case("method with spaces", "method with spaces")]
#[case("method\nwith\nnewlines", "method with newlines")]
#[case("method\twith\ttabs", "method with tabs")]
fn test_jsonrpc_method_boundary(
    #[case] method: &str,
    #[case] _description: &str
) {
    let server = McpServer::new(setup_test_db());

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": {}
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());

    // 任何方法名称都应该返回有效响应
    assert_eq!(response.jsonrpc, "2.0");
}

/// 边界测试：超长方法名
#[test]
fn test_very_long_method_name() {
    let server = McpServer::new(setup_test_db());
    let long_method = "a".repeat(10000);

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": long_method,
        "params": {}
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());
    assert_eq!(response.jsonrpc, "2.0");
}

/// rstest 边界测试：params 边界值
#[rstest]
#[case(None, "null params")]
#[case(Some(json!({})), "empty object params")]
#[case(Some(json!([])), "empty array params")]
#[case(Some(json!(null)), "explicit null params")]
#[case(Some(json!(0)), "number params")]
#[case(Some(json!("")), "string params")]
#[case(Some(json!(false)), "boolean params")]
fn test_jsonrpc_params_boundary(
    #[case] params: Option<Value>,
    #[case] _description: &str
) {
    let db = setup_test_db();
    setup_test_table(&db);
    let server = McpServer::new(db);

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "query",
        "params": params,
        "table": "users"
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());

    // 任何 params 格式都应该返回有效响应
    assert_eq!(response.jsonrpc, "2.0");
}

/// rstest 边界测试：数值边界值
#[rstest]
#[case(0, "zero")]
#[case(1, "one")]
#[case(100, "hundred")]
#[case(1000, "thousand")]
#[case(10000, "ten thousand")]
#[case(i64::MAX, "max i64")]
#[case(i64::MIN, "min i64")]
#[case(-1, "negative one")]
fn test_numeric_boundary(
    #[case] value: i64,
    #[case] _description: &str
) {
    let db = setup_test_db();
    setup_test_table(&db);
    let server = McpServer::new(db);

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "query",
        "params": {
            "operation": "query",
            "table": "users",
            "limit": value
        }
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());

    // 极值限制应该被正确处理
    assert_eq!(response.jsonrpc, "2.0");
}

/// rstest 边界测试：浮点数边界值
#[rstest]
#[case(0.0, "zero")]
#[case(-0.0, "negative zero")]
#[case(1.0, "one")]
#[case(f64::INFINITY, "positive infinity")]
#[case(f64::NEG_INFINITY, "negative infinity")]
#[case(1e-10, "very small")]
#[case(1e10, "very large")]
fn test_float_boundary(
    #[case] value: f64,
    #[case] _description: &str
) {
    let db = setup_test_db();
    setup_test_table(&db);
    let server = McpServer::new(db);

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "query",
        "params": {
            "operation": "vector_search",
            "table": "users",
            "vector": [value, value, value],
            "score_threshold": value
        }
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());

    // 浮点数边界应该被正确处理
    assert_eq!(response.jsonrpc, "2.0");
}

// ============================================================================
// 错误路径深度断言测试
// ============================================================================

/// 错误路径测试：缺失必需字段
#[test]
fn test_error_path_missing_required_fields() {
    let server = McpServer::new(setup_test_db());

    // 缺失 method 字段
    let response = server.handle_raw(r#"{"jsonrpc":"2.0","id":1}"#);
    assert_eq!(response.error.as_ref().unwrap().code, -32700);
}

/// 错误路径测试：无效的 JSON 格式
#[test]
fn test_error_path_invalid_json_formats() {
    let server = McpServer::new(setup_test_db());

    let invalid_inputs = vec![
        r#"{"jsonrpc":"2.0","id":1,"method":"test",}"#, // trailing comma
        r#"{"jsonrpc":"2.0","id":1,"method":}"#,          // missing value
        r#"{"jsonrpc":"2.0","id":1,method:"test"}"#,       // missing quote
        r#"{"jsonrpc":"2.0","id":1,"method":null}"#,        // null method
    ];

    for input in invalid_inputs {
        let response = server.handle_raw(input);
        assert!(response.error.is_some(), "无效 JSON 应返回错误");
    }
}

/// 错误路径测试：嵌套深度限制
#[test]
fn test_error_path_nesting_depth() {
    let server = McpServer::new(setup_test_db());

    // 创建深度嵌套的 JSON（1000层）
    let mut nested_value = json!(0);
    for _ in 0..1000 {
        nested_value = json!({ "nested": nested_value });
    }

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "test",
        "params": nested_value
    });

    // 深度嵌套不应该导致 panic
    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());
    assert_eq!(response.jsonrpc, "2.0");
}

/// 错误路径测试：超大输入
#[test]
fn test_error_path_large_input() {
    let server = McpServer::new(setup_test_db());

    // 创建超大的 params（1MB）
    let large_data = "x".repeat(1_000_000);
    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "test",
        "params": {
            "data": large_data
        }
    });

    // 超大输入不应该导致 panic
    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());
    assert_eq!(response.jsonrpc, "2.0");
}

/// 错误路径测试：特殊字符和Unicode边界
#[test]
fn test_error_path_special_characters() {
    let server = McpServer::new(setup_test_db());

    let special_methods = vec![
        "\u{0000}",       // null byte
        "\u{1F4A9}",      // emoji (💊)
        "\u{FEFF}",       // zero-width no-break space
        "\u{200B}",       // zero-width space
        "\u{202E}",       // right-to-left override
    ];

    for method in special_methods {
        let raw_request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method
        });

        let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());
        // 特殊字符不应该导致 panic
        assert_eq!(response.jsonrpc, "2.0");
    }
}

/// 错误路径测试：并发安全性
#[test]
fn test_error_path_concurrent_requests() {
    let server = std::sync::Arc::new(McpServer::new(setup_test_db()));

    // 模拟并发请求
    let handles: Vec<_> = (0..10)
        .map(|i| {
            let server_clone = server.clone();
            std::thread::spawn(move || {
                let raw_request = json!({
                    "jsonrpc": "2.0",
                    "id": i,
                    "method": "initialize",
                    "params": {}
                });
                server_clone.handle_raw(&serde_json::to_string(&raw_request).unwrap())
            })
        })
        .collect();

    // 等待所有线程完成
    for handle in handles {
        let response = handle.join().unwrap();
        assert_eq!(response.jsonrpc, "2.0");
    }
}

/// 测试：空输入不崩溃
#[test]
fn test_empty_input_no_crash() {
    let server = McpServer::new(setup_test_db());

    let response = server.handle_raw("");
    assert_eq!(response.jsonrpc, "2.0");
    assert!(response.error.is_some());
}

/// 测试：JSON 数组作为根节点
#[test]
fn test_json_array_as_root() {
    let server = McpServer::new(setup_test_db());

    let response = server.handle_raw(r#"[{"jsonrpc":"2.0","id":1,"method":"test"}]"#);
    assert_eq!(response.jsonrpc, "2.0");
}

/// 测试：数字作为 JSON-RPC ID
#[rstest]
#[case(0.0, "float zero")]
#[case(-1.5, "negative float")]
#[case(999999.999, "large float")]
fn test_float_id_boundary(
    #[case] id_value: f64,
    #[case] _description: &str
) {
    let server = McpServer::new(setup_test_db());

    let raw_request = json!({
        "jsonrpc": "2.0",
        "id": id_value,
        "method": "initialize"
    });

    let response = server.handle_raw(&serde_json::to_string(&raw_request).unwrap());
    assert_eq!(response.jsonrpc, "2.0");
}
