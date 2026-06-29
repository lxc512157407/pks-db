//! MCP Server handlers 覆盖率测试
//!
//! 测试 McpServer 的 7 个 JSON-RPC handler 方法：
//! initialize, tools/list, tools/call, resources/list, resources/read, prompts/list, prompts/get
//!
//! 铁律 17：AAA 模式 + 精确断言

use pks_db::PksDb;
use pks_db::mcp::McpServer;
use pks_db::mcp::server::{JsonRpcRequest, JsonRpcResponse};
use serde_json::{Value, json};

/// 构造 McpServer 实例（内存模式）
fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

/// 构造带 id 的 JSON-RPC 请求
fn make_req(id: u64, method: &str, params: Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(id)),
        method: method.to_string(),
        params: Some(params),
    }
}

/// 构造无 id 的 JSON-RPC 请求（notification）
/// 保留供未来 notification 场景测试使用（标注 allow 避免连锁删除 import）
#[allow(dead_code)]
fn make_notification(method: &str, params: Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: None,
        method: method.to_string(),
        params: Some(params),
    }
}

/// 断言响应为成功且有 result 字段
fn assert_success(resp: &JsonRpcResponse) -> &Value {
    assert!(
        resp.error.is_none(),
        "期望成功，实际 error: {:?}",
        resp.error
    );
    resp.result.as_ref().expect("result 不应为 None")
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_initialize
// ═══════════════════════════════════════════════════════════════════════

/// initialize 返回 2025-11-25 协议版本和能力列表
#[test]
fn mcp_initialize_returns_capabilities() {
    let srv = make_server();
    let req = make_req(1, "initialize", json!({}));

    let resp = srv.handle_initialize(req);

    let result = assert_success(&resp);
    assert_eq!(result["protocolVersion"], "2025-11-25");
    assert!(result["capabilities"]["tools"]["listChanged"] == true);
    assert!(result["capabilities"]["resources"]["subscribe"] == true);
    assert_eq!(result["capabilities"]["dsqp_version"], "1.5");
    assert!(result["capabilities"]["dsqp_supported_operations"].is_array());
    assert!(result["capabilities"]["dsqp_features"].is_array());
}

/// initialize 返回 serverInfo
#[test]
fn mcp_initialize_returns_server_info() {
    let srv = make_server();
    let req = make_req(1, "initialize", json!({}));

    let resp = srv.handle_initialize(req);

    let result = assert_success(&resp);
    let info = &result["serverInfo"];
    assert_eq!(info["name"], "pks-db");
    assert!(!info["version"].as_str().unwrap().is_empty());
    assert_eq!(info["title"], "PKS-DB MCP Server");
}

/// initialize 透传 request id
#[test]
fn mcp_initialize_preserves_request_id() {
    let srv = make_server();
    let req = make_req(42, "initialize", json!({}));

    let resp = srv.handle_initialize(req);

    assert_eq!(resp.id, Some(json!(42)));
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_tools_list
// ═══════════════════════════════════════════════════════════════════════

/// tools/list 返回 tools 数组
#[test]
fn mcp_tools_list_returns_tools_array() {
    let srv = make_server();
    let req = make_req(1, "tools/list", json!({}));

    let resp = srv.handle_tools_list(req);

    let result = assert_success(&resp);
    assert!(result["tools"].is_array(), "tools 应为数组");
    assert!(
        !result["tools"].as_array().unwrap().is_empty(),
        "tools 不应为空"
    );
}

/// tools/list 每个 tool 包含 name/description/inputSchema
#[test]
fn mcp_tools_list_each_tool_has_required_fields() {
    let srv = make_server();
    let req = make_req(1, "tools/list", json!({}));

    let resp = srv.handle_tools_list(req);

    let result = assert_success(&resp);
    for tool in result["tools"].as_array().unwrap() {
        assert!(tool["name"].is_string(), "tool 缺少 name");
        assert!(tool["description"].is_string(), "tool 缺少 description");
        assert!(tool["inputSchema"].is_object(), "tool 缺少 inputSchema");
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_tools_call
// ═══════════════════════════════════════════════════════════════════════

/// tools/call 缺少 params 返回错误
#[test]
fn mcp_tools_call_missing_params_returns_error() {
    let srv = make_server();
    let req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(1)),
        method: "tools/call".into(),
        params: None,
    };

    let resp = srv.handle_tools_call(req);

    assert!(resp.error.is_some(), "缺少 params 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32602);
}

/// tools/call 缺少 tool name 返回错误
#[test]
fn mcp_tools_call_missing_name_returns_error() {
    let srv = make_server();
    let req = make_req(1, "tools/call", json!({"arguments": {}}));

    let resp = srv.handle_tools_call(req);

    assert!(resp.error.is_some(), "缺少 name 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32602);
}

/// tools/call 未知工具名返回错误
#[test]
fn mcp_tools_call_unknown_tool_returns_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "nonexistent_tool",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    assert!(resp.error.is_some(), "未知工具应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32602);
}

/// tools/call list_tables 成功返回
#[test]
fn mcp_tools_call_list_tables_succeeds() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "list_tables",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    // 2025-11-25 格式：content 数组
    assert!(result["content"].is_array(), "应返回 content 数组");
    assert!(
        !result["isError"].as_bool().unwrap_or(true),
        "isError 应为 false"
    );
}

/// tools/call get_stats 成功返回
#[test]
fn mcp_tools_call_get_stats_succeeds() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "get_stats",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(!result["isError"].as_bool().unwrap_or(true));
}

/// tools/call dsqp_execute 缺少 operation 返回错误（isError: true）
#[test]
fn mcp_tools_call_dsqp_execute_missing_operation_returns_is_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "dsqp_execute",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(
        result["isError"].as_bool().unwrap_or(false),
        "dsqp_execute 缺 operation 应 isError: true"
    );
}

/// tools/call dsqp_execute 未知 operation 返回 isError
#[test]
fn mcp_tools_call_dsqp_execute_unknown_operation_returns_is_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "dsqp_execute",
            "arguments": {"operation": "invalid_op"}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(result["isError"].as_bool().unwrap_or(false));
}

/// tools/call create_table 缺少参数返回 isError
#[test]
fn mcp_tools_call_create_table_missing_args_returns_is_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "create_table",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(
        result["isError"].as_bool().unwrap_or(false),
        "create_table 缺少 table_name 应返回 isError"
    );
}

/// tools/call admin 缺少 action 返回 isError
#[test]
fn mcp_tools_call_admin_missing_action_returns_is_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "admin",
            "arguments": {}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(result["isError"].as_bool().unwrap_or(false));
}

/// tools/call admin 未知 action 返回 isError
#[test]
fn mcp_tools_call_admin_unknown_action_returns_is_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "tools/call",
        json!({
            "name": "admin",
            "arguments": {"action": "invalid_action"}
        }),
    );

    let resp = srv.handle_tools_call(req);

    let result = assert_success(&resp);
    assert!(result["isError"].as_bool().unwrap_or(false));
}

/// tools/call create_table 成功后 list_tables 可见
#[test]
fn mcp_tools_call_create_table_then_list_tables() {
    let srv = make_server();

    // 先创建表
    let create_req = make_req(
        1,
        "tools/call",
        json!({
            "name": "create_table",
            "arguments": {
                "table_name": "test_mcp_table",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true}
                ]
            }
        }),
    );
    let create_resp = srv.handle_tools_call(create_req);
    let create_result = assert_success(&create_resp);
    assert!(
        !create_result["isError"].as_bool().unwrap_or(true),
        "create_table 应成功"
    );

    // 然后列出表
    let list_req = make_req(
        2,
        "tools/call",
        json!({
            "name": "list_tables",
            "arguments": {}
        }),
    );
    let list_resp = srv.handle_tools_call(list_req);
    let list_result = assert_success(&list_resp);
    let text = list_result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("test_mcp_table"),
        "list_tables 应包含刚创建的表"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_resources_list
// ═══════════════════════════════════════════════════════════════════════

/// resources/list 返回 resources 数组
#[test]
fn mcp_resources_list_returns_resources() {
    let srv = make_server();
    let req = make_req(1, "resources/list", json!({}));

    let resp = srv.handle_resources_list(req);

    let result = assert_success(&resp);
    assert!(result["resources"].is_array(), "resources 应为数组");
    assert!(
        !result["resources"].as_array().unwrap().is_empty(),
        "resources 不应为空"
    );
}

/// resources/list 每个 resource 包含 uri/name/mimeType
#[test]
fn mcp_resources_list_each_has_required_fields() {
    let srv = make_server();
    let req = make_req(1, "resources/list", json!({}));

    let resp = srv.handle_resources_list(req);

    let result = assert_success(&resp);
    for resource in result["resources"].as_array().unwrap() {
        assert!(resource["uri"].is_string(), "resource 缺少 uri");
        assert!(resource["name"].is_string(), "resource 缺少 name");
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_resources_read
// ═══════════════════════════════════════════════════════════════════════

/// resources/read pks://info 返回基本信息
#[test]
fn mcp_resources_read_info_succeeds() {
    let srv = make_server();
    let req = make_req(1, "resources/read", json!({"uri": "pks://info"}));

    let resp = srv.handle_resources_read(req);

    let result = assert_success(&resp);
    assert!(result["contents"].is_array());
    let text = result["contents"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("storage_engines") || text.contains("features") || text.contains("dsqp"),
        "info 应包含基本信息，实际: {text}"
    );
}

/// resources/read pks://schema 返回 schema 信息
#[test]
fn mcp_resources_read_schema_succeeds() {
    let srv = make_server();
    let req = make_req(1, "resources/read", json!({"uri": "pks://schema"}));

    let resp = srv.handle_resources_read(req);

    let result = assert_success(&resp);
    assert!(result["contents"].is_array());
}

/// resources/read pks://audit 返回审计信息
#[test]
fn mcp_resources_read_audit_succeeds() {
    let srv = make_server();
    let req = make_req(1, "resources/read", json!({"uri": "pks://audit"}));

    let resp = srv.handle_resources_read(req);

    let result = assert_success(&resp);
    assert!(result["contents"].is_array());
}

/// resources/read 未知 URI 返回错误
#[test]
fn mcp_resources_read_unknown_uri_returns_error() {
    let srv = make_server();
    let req = make_req(1, "resources/read", json!({"uri": "pks://unknown"}));

    let resp = srv.handle_resources_read(req);

    assert!(resp.error.is_some(), "未知 URI 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32602);
}

/// resources/read 缺少 uri 时默认空字符串也返回错误
#[test]
fn mcp_resources_read_empty_uri_returns_error() {
    let srv = make_server();
    let req = make_req(1, "resources/read", json!({}));

    let resp = srv.handle_resources_read(req);

    assert!(resp.error.is_some(), "空 URI 应返回 error");
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_prompts_list
// ═══════════════════════════════════════════════════════════════════════

/// prompts/list 返回 prompts 数组
#[test]
fn mcp_prompts_list_returns_prompts() {
    let srv = make_server();
    let req = make_req(1, "prompts/list", json!({}));

    let resp = srv.handle_prompts_list(req);

    let result = assert_success(&resp);
    assert!(result["prompts"].is_array(), "prompts 应为数组");
    assert!(
        !result["prompts"].as_array().unwrap().is_empty(),
        "prompts 不应为空"
    );
}

/// prompts/list 每个 prompt 包含 name/description
#[test]
fn mcp_prompts_list_each_has_name_and_description() {
    let srv = make_server();
    let req = make_req(1, "prompts/list", json!({}));

    let resp = srv.handle_prompts_list(req);

    let result = assert_success(&resp);
    for prompt in result["prompts"].as_array().unwrap() {
        assert!(prompt["name"].is_string());
        assert!(prompt["description"].is_string());
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_prompts_get
// ═══════════════════════════════════════════════════════════════════════

/// prompts/get search_similar 成功返回
#[test]
fn mcp_prompts_get_search_similar_succeeds() {
    let srv = make_server();
    let req = make_req(
        1,
        "prompts/get",
        json!({
            "name": "search_similar",
            "arguments": {"query": "test"}
        }),
    );

    let resp = srv.handle_prompts_get(req);

    let result = assert_success(&resp);
    assert!(result["messages"].is_array());
    assert_eq!(result["description"], "Prompt: search_similar");
}

/// prompts/get insert_and_remember 成功返回
#[test]
fn mcp_prompts_get_insert_and_remember_succeeds() {
    let srv = make_server();
    let req = make_req(
        1,
        "prompts/get",
        json!({
            "name": "insert_and_remember",
            "arguments": {"data": "hello"}
        }),
    );

    let resp = srv.handle_prompts_get(req);

    let result = assert_success(&resp);
    assert!(result["messages"].is_array());
}

/// prompts/get 未知 prompt 返回错误
#[test]
fn mcp_prompts_get_unknown_prompt_returns_error() {
    let srv = make_server();
    let req = make_req(
        1,
        "prompts/get",
        json!({
            "name": "unknown_prompt"
        }),
    );

    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_some(), "未知 prompt 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32602);
}

/// prompts/get 缺少 name 参数默认为空字符串返回错误
#[test]
fn mcp_prompts_get_missing_name_returns_error() {
    let srv = make_server();
    let req = make_req(1, "prompts/get", json!({}));

    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_some(), "缺少 name 应返回 error");
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_raw 间接测试
// ═══════════════════════════════════════════════════════════════════════

/// handle_raw 解析非法 JSON 返回 Parse error
#[test]
fn mcp_handle_raw_parse_error() {
    let srv = make_server();
    let resp = srv.handle_raw("not valid json");
    assert!(resp.error.is_some(), "非法 JSON 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32700);
}

/// handle_raw 未知 method 返回 Method not found
#[test]
fn mcp_handle_raw_unknown_method() {
    let srv = make_server();
    let resp = srv.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"unknown.method"}"#);
    assert!(resp.error.is_some(), "未知 method 应返回 error");
    assert_eq!(resp.error.as_ref().unwrap().code, -32601);
}

/// handle_raw notification (no id) 的 initialized 不返回错误
#[test]
fn mcp_handle_raw_initialized_notification() {
    let srv = make_server();
    let resp = srv.handle_raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    // notifications/initialized 无 id 时返回 success with null result
    assert!(resp.error.is_none());
    assert_eq!(resp.id, None);
}
