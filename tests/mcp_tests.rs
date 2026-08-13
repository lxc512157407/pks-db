#![allow(clippy::unnecessary_unwrap)]
//! MCP 模块覆盖率测试 — 阶段 1：达到 100% 覆盖率
//!
//! 测试目标：覆盖 mcp/ 模块所有未测试的代码路径
//! 覆盖范围：
//!   - MCP Server 核心功能（serve, handle_raw, 各种 handler）
//!   - 工具调用（dsqp_execute, create_table, list_tables, get_stats, admin）
//!   - 资源和提示模板处理
//!   - 事务处理（Saga, Pipeline）
//!   - HTTP SSE 功能
//!   - Session 管理
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::engine::PksDb;
use pks_db::entity::EntityDef;
use pks_db::entity::field::FieldType;
use pks_db::mcp::server::jsonrpc::{error, error_with_data, success};
use pks_db::mcp::server::{JsonRpcRequest, McpServer};
use serde_json::{Value, json};
use tempfile::TempDir;

/// 创建测试数据库实例
fn setup_test_db() -> (PksDb, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).unwrap();
    (db, temp_dir)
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
            pks_db::entity::field::FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity_def).unwrap();
}

#[cfg(test)]
mod mcp_server_core_tests {
    use super::*;

    /// 测试：McpServer 创建
    #[test]
    fn test_mcp_server_creation() {
        let (db, _temp_dir) = setup_test_db();
        // 源码允许构造 McpServer，不会 panic
        let _server = McpServer::new(db);
        // 这个测试验证了构造函数的正常工作
    }

    /// 测试：handle_raw 处理空请求
    #[test]
    fn test_handle_raw_empty_request() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let response = server.handle_raw("");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32700,
            "空请求应返回 parse error"
        );
    }

    /// 测试：handle_raw 处理无效 JSON
    #[test]
    fn test_handle_raw_invalid_json() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let response = server.handle_raw("not a json");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32700,
            "无效 JSON 应返回 parse error"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Parse error"),
            "错误消息应包含 Parse error"
        );
    }

    /// 测试：handle_raw 处理不完整 JSON
    #[test]
    fn test_handle_raw_incomplete_json() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let response = server.handle_raw(r#"{"jsonrpc":"2.0","id":1,"method":"#);
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32700,
            "不完整 JSON 应返回 parse error"
        );
    }

    /// 测试：handle_raw 处理有效请求但缺少必需字段
    #[test]
    fn test_handle_raw_missing_method() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let response = server.handle_raw(r#"{"jsonrpc":"2.0","id":1}"#);
        // 缺少method字段会导致JSON解析失败，返回Parse error而不是method not found
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32700,
            "缺少 method 应返回 parse error（无法构造有效的JsonRpcRequest）"
        );
    }

    /// 测试：initialize 方法正常响应
    #[test]
    fn test_handle_initialize_success() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "initialize".to_string(),
            params: Some(json!({})),
        };

        let response = server.handle_initialize(request);
        assert!(response.result.is_some(), "initialize 应返回成功结果");
        assert!(response.error.is_none(), "initialize 不应返回错误");

        let result = response.result.unwrap();
        assert!(
            result.get("protocolVersion").is_some(),
            "应包含 protocolVersion"
        );
        assert!(result.get("capabilities").is_some(), "应包含 capabilities");
        assert!(result.get("serverInfo").is_some(), "应包含 serverInfo");
    }

    /// 测试：initialized 方法（notification）
    #[test]
    fn test_handle_initialized_notification() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let raw = r#"{"jsonrpc":"2.0","id":1,"method":"initialized","params":{}}"#;
        let response = server.handle_raw(raw);

        assert!(response.result.is_some(), "initialized 应返回成功结果");
        assert!(response.error.is_none(), "initialized 不应返回错误");
    }

    /// 测试：notifications/initialized 不需要响应（无 id）
    #[test]
    fn test_handle_notifications_initialized_no_id() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let raw = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let response = server.handle_raw(raw);

        assert!(response.result.is_some(), "notifications 应返回成功结果");
        assert!(response.id.is_none(), "notification 响应的 id 应为 null");
    }

    /// 测试：tools/list 方法
    #[test]
    fn test_handle_tools_list() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "tools/list".to_string(),
            params: None,
        };

        let response = server.handle_tools_list(request);
        assert!(response.result.is_some(), "tools/list 应返回成功结果");

        let result = response.result.unwrap();
        let tools = result.get("tools").and_then(|t| t.as_array());
        assert!(tools.is_some(), "应包含 tools 数组");
        assert!(!tools.unwrap().is_empty(), "tools 数组不应为空");
    }

    /// 测试：resources/list 方法
    #[test]
    fn test_handle_resources_list() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/list".to_string(),
            params: None,
        };

        let response = server.handle_resources_list(request);
        assert!(response.result.is_some(), "resources/list 应返回成功结果");

        let result = response.result.unwrap();
        let resources = result.get("resources").and_then(|r| r.as_array());
        assert!(resources.is_some(), "应包含 resources 数组");
        assert!(!resources.unwrap().is_empty(), "resources 数组不应为空");
    }

    /// 测试：prompts/list 方法
    #[test]
    fn test_handle_prompts_list() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "prompts/list".to_string(),
            params: None,
        };

        let response = server.handle_prompts_list(request);
        assert!(response.result.is_some(), "prompts/list 应返回成功结果");

        let result = response.result.unwrap();
        let prompts = result.get("prompts").and_then(|p| p.as_array());
        assert!(prompts.is_some(), "应包含 prompts 数组");
        assert!(!prompts.unwrap().is_empty(), "prompts 数组不应为空");
    }

    /// 测试：未知方法返回错误
    #[test]
    fn test_handle_unknown_method() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let raw = r#"{"jsonrpc":"2.0","id":1,"method":"unknown_method"}"#;
        let response = server.handle_raw(raw);

        assert!(response.error.is_some(), "未知方法应返回错误");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32601,
            "应返回 method not found"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("unknown_method"),
            "错误消息应包含方法名"
        );
    }
}

#[cfg(test)]
mod mcp_tools_call_tests {
    use super::*;

    /// 测试：tools/call 缺少 params 参数
    #[test]
    fn test_tools_call_missing_params() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "tools/call".to_string(),
            params: None,
        };

        let response = server.handle_tools_call(request);
        // 参数缺失时返回 JSON-RPC error，而不是包装的 result
        assert!(response.error.is_some(), "缺少 params 应返回 error");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Missing params"),
            "错误消息应包含 Missing params"
        );
    }

    /// 测试：tools/call 缺少 name 参数
    #[test]
    fn test_tools_call_missing_name() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "tools/call".to_string(),
            params: Some(json!({"arguments": {}})),
        };

        let response = server.handle_tools_call(request);
        // name 缺失时返回 JSON-RPC error
        assert!(response.error.is_some(), "缺少 name 应返回 error");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Missing tool name"),
            "错误消息应包含 Missing tool name"
        );
    }

    /// 测试：tools/call 未知工具名称
    #[test]
    fn test_tools_call_unknown_tool() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "tools/call".to_string(),
            params: Some(json!({"name": "unknown_tool", "arguments": {}})),
        };

        let response = server.handle_tools_call(request);
        // 未知工具时返回 JSON-RPC error
        assert!(response.error.is_some(), "未知工具应返回 error");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Unknown tool"),
            "错误消息应包含 Unknown tool"
        );
    }

    /// 测试：list_tables 工具
    #[test]
    fn test_call_list_tables() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = McpServer::new(db);

        let result = server.call_list_tables();

        assert!(result.is_ok(), "list_tables 应成功");
        let response_text = result.unwrap();
        assert!(response_text.contains("users"), "应包含创建的表名");
    }

    /// 测试：get_stats 工具
    #[test]
    fn test_call_get_stats() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let result = server.call_get_stats();

        assert!(result.is_ok(), "get_stats 应成功");
        let response_text = result.unwrap();
        assert!(!response_text.is_empty(), "应返回统计信息");
    }

    /// 测试：admin 工具缺少 action 参数
    #[test]
    fn test_call_admin_missing_action() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let args = json!({});
        let result = server.call_admin(&args);

        assert!(result.is_err(), "缺少 action 应返回错误");
        assert!(
            result.unwrap_err().contains("action"),
            "错误消息应包含 action"
        );
    }

    /// 测试：admin 工具无效 action
    #[test]
    fn test_call_admin_invalid_action() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let args = json!({"action": "invalid_action"});
        let result = server.call_admin(&args);

        assert!(result.is_err(), "无效 action 应返回错误");
    }
}

#[cfg(test)]
mod mcp_resources_tests {
    use super::*;

    /// 测试：resources/read 缺少 uri 参数
    #[test]
    fn test_resources_read_missing_uri() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/read".to_string(),
            params: Some(json!({})),
        };

        let response = server.handle_resources_read(request);
        // 缺少 uri 时默认为空字符串，应返回 unknown resource 错误
        assert!(response.error.is_some(), "缺少 uri 应返回错误");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
    }

    /// 测试：resources/read 未知 uri
    #[test]
    fn test_resources_read_unknown_uri() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/read".to_string(),
            params: Some(json!({"uri": "pks://unknown"})),
        };

        let response = server.handle_resources_read(request);
        assert!(response.error.is_some(), "未知 uri 应返回错误");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Unknown resource"),
            "错误消息应包含 Unknown resource"
        );
    }

    /// 测试：resources/read pks://info
    #[test]
    fn test_resources_read_info() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/read".to_string(),
            params: Some(json!({"uri": "pks://info"})),
        };

        let response = server.handle_resources_read(request);
        assert!(response.result.is_some(), "pks://info 应返回成功");
        assert!(response.error.is_none(), "不应返回错误");
    }

    /// 测试：resources/read pks://schema
    #[test]
    fn test_resources_read_schema() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/read".to_string(),
            params: Some(json!({"uri": "pks://schema"})),
        };

        let response = server.handle_resources_read(request);
        assert!(response.result.is_some(), "pks://schema 应返回成功");
        assert!(response.error.is_none(), "不应返回错误");

        let result = response.result.unwrap();
        let contents = result.get("contents").and_then(|c| c.as_array());
        assert!(contents.is_some(), "应包含 contents 数组");
        assert!(!contents.unwrap().is_empty(), "contents 不应为空");
    }

    /// 测试：resources/read pks://audit
    #[test]
    fn test_resources_read_audit() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "resources/read".to_string(),
            params: Some(json!({"uri": "pks://audit"})),
        };

        let response = server.handle_resources_read(request);
        assert!(response.result.is_some(), "pks://audit 应返回成功");
        assert!(response.error.is_none(), "不应返回错误");

        let result = response.result.unwrap();
        let contents = result.get("contents").and_then(|c| c.as_array());
        assert!(contents.is_some(), "应包含 contents 数组");
    }
}

#[cfg(test)]
mod mcp_prompts_tests {
    use super::*;

    /// 测试：prompts/get 缺少 name 参数
    #[test]
    fn test_prompts_get_missing_name() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "prompts/get".to_string(),
            params: Some(json!({})),
        };

        let response = server.handle_prompts_get(request);
        // 缺少 name 时默认为空字符串，应返回 unknown prompt 错误
        assert!(response.error.is_some(), "缺少 name 应返回错误");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
        assert!(
            response
                .error
                .as_ref()
                .unwrap()
                .message
                .contains("Unknown prompt"),
            "错误消息应包含 Unknown prompt"
        );
    }

    /// 测试：prompts/get 未知 prompt 名称
    #[test]
    fn test_prompts_get_unknown_prompt() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "prompts/get".to_string(),
            params: Some(json!({"name": "unknown_prompt"})),
        };

        let response = server.handle_prompts_get(request);
        assert!(response.error.is_some(), "未知 prompt 应返回错误");
        assert_eq!(
            response.error.as_ref().unwrap().code,
            -32602,
            "应返回 invalid params"
        );
    }

    /// 测试：prompts/get search_similar
    #[test]
    fn test_prompts_get_search_similar() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "prompts/get".to_string(),
            params: Some(
                json!({"name": "search_similar", "arguments": {"table": "users", "query": "test"}}),
            ),
        };

        let response = server.handle_prompts_get(request);
        assert!(response.result.is_some(), "search_similar 应返回成功");
        assert!(response.error.is_none(), "不应返回错误");

        let result = response.result.unwrap();
        let messages = result.get("messages").and_then(|m| m.as_array());
        assert!(messages.is_some(), "应包含 messages 数组");
    }

    /// 测试：prompts/get insert_and_remember
    #[test]
    fn test_prompts_get_insert_and_remember() {
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let request = JsonRpcRequest {
            id: Some(json!(1)),
            method: "prompts/get".to_string(),
            params: Some(
                json!({"name": "insert_and_remember", "arguments": {"table": "users", "data": {"name": "test"}}}),
            ),
        };

        let response = server.handle_prompts_get(request);
        assert!(response.result.is_some(), "insert_and_remember 应返回成功");
        assert!(response.error.is_none(), "不应返回错误");

        let result = response.result.unwrap();
        let messages = result.get("messages").and_then(|m| m.as_array());
        assert!(messages.is_some(), "应包含 messages 数组");
    }
}

#[cfg(test)]
mod jsonrpc_helper_tests {
    use super::*;

    /// 测试：success 辅助函数
    #[test]
    fn test_jsonrpc_success() {
        let result = json!({"status": "ok"});
        let response = success(Some(json!(1)), result.clone());

        assert_eq!(response.jsonrpc, "2.0", "jsonrpc 版本应为 2.0");
        assert!(response.result.is_some(), "应包含 result");
        assert!(response.error.is_none(), "不应包含 error");
        assert_eq!(response.result.unwrap(), result, "result 应等于传入值");
    }

    /// 测试：success with null id
    #[test]
    fn test_jsonrpc_success_null_id() {
        let result = json!({"status": "ok"});
        let response = success(None::<Value>, result.clone());

        assert!(response.id.is_none(), "id 应为 None");
        assert!(response.result.is_some(), "应包含 result");
    }

    /// 测试：error 辅助函数
    #[test]
    fn test_jsonrpc_error() {
        let response = error(Some(json!(1)), -32603, "internal error");

        assert_eq!(response.jsonrpc, "2.0", "jsonrpc 版本应为 2.0");
        assert!(response.result.is_none(), "不应包含 result");
        assert!(response.error.is_some(), "应包含 error");

        let error_obj = response.error.unwrap();
        assert_eq!(error_obj.code, -32603, "错误代码应为 -32603");
        assert_eq!(error_obj.message, "internal error", "错误消息应匹配");
        assert!(error_obj.data.is_none(), "不应包含附加数据");
    }

    /// 测试：error with null id
    #[test]
    fn test_jsonrpc_error_null_id() {
        let response = error(None::<Value>, -32700, "Parse error");

        assert!(response.id.is_none(), "id 应为 None");
        assert!(response.error.is_some(), "应包含 error");
    }

    /// 测试：error_with_data 辅助函数
    #[test]
    fn test_jsonrpc_error_with_data() {
        let data = json!({"details": "missing field"});
        let response = error_with_data(Some(json!(1)), -32602, "Invalid params", data.clone());

        assert!(response.result.is_none(), "不应包含 result");
        assert!(response.error.is_some(), "应包含 error");

        let error_obj = response.error.unwrap();
        assert_eq!(error_obj.code, -32602, "错误代码应为 -32602");
        assert_eq!(error_obj.message, "Invalid params", "错误消息应匹配");
        assert!(error_obj.data.is_some(), "应包含附加数据");
        assert_eq!(error_obj.data.unwrap(), data, "附加数据应匹配");
    }
}
