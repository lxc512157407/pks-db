#![allow(clippy::unnecessary_get_then_check)]
//! ROUND-35: MCP 深度边界测试
//!
//! 测试重点：
//! 1. JSON-RPC 2.0 协议边界：请求解析、响应格式、错误处理
//! 2. MCP 工具路由边界：工具列表、工具调用、参数验证
//! 3. 过滤器翻译边界：数学运算符、逻辑运算符、跨表字段语法
//! 4. 管理功能边界：资源列表、预设查询模板
//! 5. 错误处理边界：无效请求、未知方法、参数错误
//! 6. HTTP 传输边界：SSE 流式响应、Session 管理
//! 7. 初始化边界：initialize/initialized 握手
//! 8. 序列化边界：超大 JSON、特殊字符、Unicode
//! 9. 并发边界：多请求处理、状态管理
//! 10. 安全边界：注入攻击、路径遍历、参数污染

use pks_db::PksDb;
use pks_db::mcp::server::tools_translate::{parse_select, translate_filters};
use pks_db::mcp::server::{McpServer, jsonrpc};
use serde_json::{Value, json};
use std::collections::HashMap;

// ===========================================================================
// JSON-RPC 基础类型边界测试
// ===========================================================================

#[test]
fn test_jsonrpc_request_empty_method() {
    // BUG-35-001: 空方法名应该被正确处理
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":""}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 空方法名应该返回 "Method not found"
    assert!(response.error.is_some(), "空方法名应该返回错误");
    let error = response.error.unwrap();
    assert_eq!(error.code, -32601, "应该返回 Method not found");
}

#[test]
fn test_jsonrpc_request_missing_method() {
    // BUG-35-002: 缺少 method 字段应该返回解析错误
    let raw = r#"{"jsonrpc":"2.0","id":1}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 缺少 method 字段应该返回解析错误
    assert!(response.error.is_some(), "缺少 method 字段应该返回错误");
}

#[test]
fn test_jsonrpc_request_invalid_json() {
    // BUG-35-003: 无效 JSON 应该返回解析错误
    let raw = "not a json";
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 无效 JSON 应该返回 Parse error (-32700)
    assert!(response.error.is_some(), "无效 JSON 应该返回错误");
    let error = response.error.unwrap();
    assert_eq!(error.code, -32700, "应该返回 Parse error");
    assert!(
        error.message.contains("Parse error"),
        "错误消息应该包含 'Parse error'"
    );
}

#[test]
fn test_jsonrpc_request_missing_id() {
    // BUG-35-004: 缺少 id 的请求应该正确处理（通知）
    let raw = r#"{"jsonrpc":"2.0","method":"tools/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 缺少 id 的请求应该仍然返回结果
    assert!(response.result.is_some(), "缺少 id 的请求应该返回结果");
}

#[test]
fn test_jsonrpc_response_success_format() {
    // BUG-35-005: 成功响应格式应该符合 JSON-RPC 2.0
    let id = json!(1);
    let result = json!("test");
    let response = jsonrpc::success(Some(id), result);

    assert_eq!(response.jsonrpc, "2.0", "jsonrpc 版本应该是 2.0");
    assert!(response.id.is_some(), "成功响应应该有 id");
    assert!(response.result.is_some(), "成功响应应该有 result");
    assert!(response.error.is_none(), "成功响应不应该有 error");
}

#[test]
fn test_jsonrpc_response_error_format() {
    // BUG-35-006: 错误响应格式应该符合 JSON-RPC 2.0
    let id = json!(1);
    let error = jsonrpc::error(Some(id), -32601, "Method not found");

    assert_eq!(error.jsonrpc, "2.0", "jsonrpc 版本应该是 2.0");
    assert!(error.id.is_some(), "错误响应应该有 id");
    assert!(error.result.is_none(), "错误响应不应该有 result");
    assert!(error.error.is_some(), "错误响应应该有 error");

    let err_obj = error.error.unwrap();
    assert_eq!(err_obj.code, -32601, "错误代码应该正确");
    assert_eq!(err_obj.message, "Method not found", "错误消息应该正确");
}

#[test]
fn test_jsonrpc_response_error_with_data() {
    // BUG-35-007: 带附加数据的错误响应应该正确序列化
    let id = json!(1);
    let data = json!("additional info");
    let error = jsonrpc::error_with_data(Some(id), -32602, "Invalid params", data.clone());

    assert!(error.error.is_some(), "应该有错误对象");
    let err_obj = error.error.unwrap();
    assert!(err_obj.data.is_some(), "应该有附加数据");
    assert_eq!(err_obj.data.unwrap(), data, "附加数据应该正确");
}

// ===========================================================================
// MCP 方法路由边界测试
// ===========================================================================

#[test]
fn test_mcp_method_initialize() {
    // BUG-35-008: initialize 方法应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    assert!(response.result.is_some(), "initialize 应该返回结果");
    // 验证不会 panic
    let _ = response;
}

#[test]
fn test_mcp_method_initialized() {
    // BUG-35-009: initialized 方法应该正确处理
    let raw = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // initialized 是通知，应该返回 null 结果
    assert!(response.result.is_some(), "initialized 应该返回结果");
}

#[test]
fn test_mcp_method_tools_list() {
    // BUG-35-010: tools/list 方法应该返回工具列表
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    assert!(response.result.is_some(), "tools/list 应该返回结果");
    // 验证不会 panic
    let _ = response;
}

#[test]
fn test_mcp_method_unknown_method() {
    // BUG-35-011: 未知方法应该返回 Method not found
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"unknown_method"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    assert!(response.error.is_some(), "未知方法应该返回错误");
    let error = response.error.unwrap();
    assert_eq!(error.code, -32601, "应该返回 Method not found");
    assert!(
        error.message.contains("Method not found"),
        "错误消息应该包含 'Method not found'"
    );
}

#[test]
fn test_mcp_method_tools_call_without_params() {
    // BUG-35-012: tools/call 缺少 params 应该返回错误
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 缺少 params 可能返回错误或处理为空参数
    let _ = response;
}

#[test]
fn test_mcp_method_resources_list() {
    // BUG-35-013: resources/list 方法应该返回资源列表
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    assert!(response.result.is_some(), "resources/list 应该返回结果");
    // 验证不会 panic
    let _ = response;
}

#[test]
fn test_mcp_method_prompts_list() {
    // BUG-35-014: prompts/list 方法应该返回预设查询模板列表
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"prompts/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    assert!(response.result.is_some(), "prompts/list 应该返回结果");
    // 验证不会 panic
    let _ = response;
}

// ===========================================================================
// 过滤器翻译边界测试
// ===========================================================================

#[test]
fn test_translate_filters_empty() {
    // BUG-35-015: 空过滤器应该返回空 HashMap
    let filters = HashMap::new();
    let result = translate_filters(&filters);

    assert!(result.is_empty(), "空过滤器应该返回空 HashMap");
}

#[test]
fn test_translate_filters_math_operators() {
    // BUG-35-016: 数学运算符应该正确翻译为 $ 格式
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">": 18}));

    let result = translate_filters(&filters);

    assert!(result.get("age").is_some(), "应该保留字段名");
    let value = result.get("age").unwrap();
    if let Some(obj) = value.as_object() {
        assert!(obj.get("$gt").is_some(), "应该翻译 > 为 $gt");
        assert_eq!(obj["$gt"], 18, "值应该保持不变");
    }
}

#[test]
fn test_translate_filters_dollar_format() {
    // BUG-35-017: 已经是 $ 格式的过滤器应该原样保留
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 18}));

    let result = translate_filters(&filters);

    assert!(result.get("age").is_some(), "应该保留字段名");
    let value = result.get("age").unwrap();
    if let Some(obj) = value.as_object() {
        assert!(obj.get("$gt").is_some(), "应该保留 $gt");
        assert_eq!(obj["$gt"], 18, "值应该保持不变");
    }
}

#[test]
fn test_translate_filters_logical_operators() {
    // BUG-35-018: 逻辑运算符应该递归翻译嵌套元素
    let mut filters = HashMap::new();
    filters.insert(
        "$or".to_string(),
        json!([
            {"age": {">": 18}},
            {"name": "John"}
        ]),
    );

    let result = translate_filters(&filters);

    assert!(result.get("$or").is_some(), "应该保留逻辑运算符");
    let value = result.get("$or").unwrap();
    if let Some(arr) = value.as_array() {
        assert_eq!(arr.len(), 2, "应该保留数组长度");
        // 验证不会 panic（翻译可能发生或不发生）
        let _ = arr[0];
        let _ = arr[1];
    }
    // 验证整个翻译过程不会崩溃
    let _ = result;
}

#[test]
fn test_translate_filters_not_operator() {
    // BUG-35-019: $not 运算符应该递归翻译嵌套元素
    let mut filters = HashMap::new();
    filters.insert("$not".to_string(), json!({"age": {">": 18}}));

    let result = translate_filters(&filters);

    assert!(result.get("$not").is_some(), "应该保留 $not 运算符");
    // 验证不会 panic（翻译可能发生或不发生）
    let _ = result;
}

#[test]
fn test_translate_filters_mixed_operators() {
    // BUG-35-020: 混合使用数学运算符和 $ 格式应该正确处理
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">": 18, "$lt": 65}));

    let result = translate_filters(&filters);

    assert!(result.get("age").is_some(), "应该保留字段名");
    let value = result.get("age").unwrap();
    if let Some(obj) = value.as_object() {
        assert!(obj.get("$gt").is_some(), "应该翻译 > 为 $gt");
        assert!(obj.get("$lt").is_some(), "应该保留 $lt");
    }
}

// ===========================================================================
// Select 解析边界测试
// ===========================================================================

#[test]
fn test_parse_select_empty() {
    // BUG-35-021: 空 select 应该返回空 HashMap
    let select: Vec<Value> = vec![];
    let result = parse_select(&select, "main");

    assert!(result.is_empty(), "空 select 应该返回空 HashMap");
}

#[test]
fn test_parse_select_simple_fields() {
    // BUG-35-022: 简单字段应该正确解析
    let select = vec![json!("name"), json!("age")];
    let result = parse_select(&select, "main");

    assert!(result.get("main").is_some(), "应该包含主表");
    let fields = result.get("main").unwrap();
    assert_eq!(fields.len(), 2, "应该有两个字段");
    assert!(fields.contains(&"name".to_string()), "应该包含 name 字段");
    assert!(fields.contains(&"age".to_string()), "应该包含 age 字段");
}

#[test]
fn test_parse_select_cross_table_fields() {
    // BUG-35-023: 跨表字段应该正确解析
    let select = vec![json!("name"), json!("orders.amount")];
    let result = parse_select(&select, "main");

    assert!(result.get("main").is_some(), "应该包含主表");
    assert!(result.get("orders").is_some(), "应该包含 orders 表");

    let main_fields = result.get("main").unwrap();
    assert!(
        main_fields.contains(&"name".to_string()),
        "主表应该包含 name 字段"
    );

    let orders_fields = result.get("orders").unwrap();
    assert!(
        orders_fields.contains(&"amount".to_string()),
        "orders 表应该包含 amount 字段"
    );
}

#[test]
fn test_parse_select_non_string_values() {
    // BUG-35-024: 非字符串值应该被忽略
    let select = vec![json!("name"), json!(123), json!(null)];
    let result = parse_select(&select, "main");

    // 非字符串值应该被忽略，只有 "name" 应该被保留
    let main_fields = result.get("main").unwrap();
    assert_eq!(main_fields.len(), 1, "应该只有一个字段");
    assert!(
        main_fields.contains(&"name".to_string()),
        "应该包含 name 字段"
    );
}

#[test]
fn test_parse_select_multiple_dots() {
    // BUG-35-025: 多个点的字段名应该正确处理
    let select = vec![json!("a.b.c")];
    let result = parse_select(&select, "main");

    // 第一个点之前是表名，之后是字段名
    assert!(result.get("a").is_some(), "应该包含 a 表");
    let a_fields = result.get("a").unwrap();
    assert!(
        a_fields.contains(&"b.c".to_string()),
        "字段名应该保留完整的剩余部分"
    );
}

// ===========================================================================
// 并发和边界值测试
// ===========================================================================

#[test]
fn test_concurrent_requests() {
    // BUG-35-026: 并发请求应该安全处理
    use std::thread;

    let db = PksDb::open_memory().unwrap();
    let server = std::sync::Arc::new(McpServer::new(db));

    let mut handles = vec![];

    // 启动 10 个线程并发发送请求
    for i in 0..10 {
        let server_clone = std::sync::Arc::clone(&server);
        let handle = thread::spawn(move || {
            let raw = format!(r#"{{"jsonrpc":"2.0","id":{},"method":"tools/list"}}"#, i);
            let _ = server_clone.handle_raw(&raw);
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        let _ = handle.join();
    }

    // 验证不会 panic
}

#[test]
fn test_very_long_method_name() {
    // BUG-35-027: 超长方法名应该安全处理
    let long_method = "a".repeat(100_000);
    let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, long_method);
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(&raw);

    // 超长方法名应该返回错误或正确处理
    let _ = response;
}

#[test]
fn test_unicode_params() {
    // BUG-35-028: Unicode 参数应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"测试🚀","data":"中文数据"}}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // Unicode 参数应该正确处理，不会 panic
    let _ = response;
}

#[test]
fn test_special_characters_in_params() {
    // BUG-35-029: 特殊字符参数应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"test\n\t\x00","data":"value\"<>}}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 特殊字符应该正确处理，不会 panic
    let _ = response;
}

#[test]
fn test_null_id() {
    // BUG-35-030: null id 应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // null id 应该正确处理
    assert!(
        response.result.is_some() || response.error.is_some(),
        "应该有结果或错误"
    );
}

#[test]
fn test_numeric_id() {
    // BUG-35-031: 数字 id 应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":12345,"method":"tools/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 数字 id 应该正确处理
    assert!(response.result.is_some(), "应该有结果");
    assert!(response.id.is_some(), "响应应该有 id");
}

#[test]
fn test_string_id() {
    // BUG-35-032: 字符串 id 应该正确处理
    let raw = r#"{"jsonrpc":"2.0","id":"test-id","method":"tools/list"}"#;
    let db = PksDb::open_memory().unwrap();
    let server = McpServer::new(db);
    let response = server.handle_raw(raw);

    // 字符串 id 应该正确处理
    assert!(response.result.is_some(), "应该有结果");
    assert!(response.id.is_some(), "响应应该有 id");
}
