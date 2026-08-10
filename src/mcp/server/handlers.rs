/// JSON-RPC 方法处理器：initialize / tools / resources / prompts
use serde_json::json;

use super::jsonrpc::{self, JsonRpcRequest, JsonRpcResponse};
use super::registry;

impl super::McpServer {
    /// 检查是否允许通过 MCP 读取审计日志（🔴-3 修复）。
    ///
    /// `pks://audit` 包含操作历史，默认不允许 MCP 客户端读取。
    /// 需显式设置环境变量 `PKS_DB_ALLOW_MCP_AUDIT=1` 才放行。
    fn allow_mcp_audit_read() -> bool {
        std::env::var("PKS_DB_ALLOW_MCP_AUDIT")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }

    /// initialize：MCP 握手（2025-11-25 协议版本 + DSQP v1.5）
    pub fn handle_initialize(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        // MCP2 修复：从 DsqpOperation 自动派生，不再硬编码 9 个类目
        let all_ops = crate::protocol::DsqpOperation::all_operation_names();
        let all_ops_json: Vec<serde_json::Value> =
            all_ops.iter().map(|s| serde_json::json!(s)).collect();
        jsonrpc::success(
            req.id,
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {
                    "tools": { "listChanged": true },
                    "resources": { "subscribe": true, "listChanged": true },
                    "prompts": { "listChanged": true },
                    "logging": {},
                    "dsqp_version": "1.5",
                    "dsqp_supported_operations": all_ops_json,
                    "dsqp_features": [
                        "dry_run", "explain", "warnings", "type_safety",
                        "watch_poll", "watch_notification_push", "watch_stop",
                        "pipeline_serial", "pipeline_parallel",
                        "saga", "memory_scoped", "contains_filter",
                        "structured_when_conditions"
                    ]
                },
                "serverInfo": {
                    "name": "pks-db",
                    "version": env!("CARGO_PKG_VERSION"),
                    "title": "PKS-DB MCP Server"
                }
            }),
        )
    }

    /// tools/list：列出所有工具
    pub fn handle_tools_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "tools": registry::mcp_tools() }))
    }

    /// tools/call：调用工具
    pub fn handle_tools_call(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let params = match req.params.as_ref() {
            Some(p) => p,
            None => {
                return jsonrpc::error_with_data(
                    req.id,
                    -32602,
                    "Missing params",
                    json!({
                        "expected_format": {
                            "name": "string (tool name)",
                            "arguments": "object (tool arguments)"
                        }
                    }),
                );
            }
        };

        let tool_name = match params.get("name").and_then(|v| v.as_str()) {
            Some(n) => n,
            None => {
                return jsonrpc::error_with_data(
                    req.id,
                    -32602,
                    "Missing tool name",
                    json!({
                        "expected_format": { "name": "<tool_name>", "arguments": {} },
                        "available_tools": [
                            "dsqp_execute", "create_table", "list_tables",
                            "get_stats", "admin"
                        ]
                    }),
                );
            }
        };

        let args = params.get("arguments").cloned().unwrap_or(json!({}));

        let result = match tool_name {
            "dsqp_execute" => self.call_dsqp(&args),
            "create_table" => self.call_create_table(&args),
            "list_tables" => self.call_list_tables(),
            "get_stats" => self.call_get_stats(),
            "admin" => self.call_admin(&args),
            _ => {
                return jsonrpc::error_with_data(
                    req.id,
                    -32602,
                    &format!("Unknown tool: {}", tool_name),
                    json!({
                        "available_tools": [
                            "dsqp_execute", "create_table", "list_tables",
                            "get_stats", "admin"
                        ]
                    }),
                );
            }
        };

        match result {
            // 2025-11-25: 结构化 tool output，content 数组
            Ok(text) => jsonrpc::success(
                req.id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }),
            ),
            // 2025-11-25: 错误时也返回 content + isError，而非 JSON-RPC error
            Err(e) => jsonrpc::success(
                req.id,
                json!({
                    "content": [{ "type": "text", "text": format!("Error: {}", e) }],
                    "isError": true
                }),
            ),
        }
    }

    /// resources/list：列出所有资源
    pub fn handle_resources_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "resources": registry::mcp_resources() }))
    }

    /// resources/read：读取资源内容
    pub fn handle_resources_read(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let uri = req
            .params
            .as_ref()
            .and_then(|p| p.get("uri"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let content = match uri {
            "pks://info" => self.resource_info(),
            "pks://schema" => self.resource_schema(),
            "pks://audit" => {
                if !Self::allow_mcp_audit_read() {
                    return jsonrpc::error_with_data(
                        req.id,
                        -32603,
                        "审计日志读取未授权：需设置环境变量 PKS_DB_ALLOW_MCP_AUDIT=1",
                        json!({ "hint": "export PKS_DB_ALLOW_MCP_AUDIT=1" }),
                    );
                }
                let entries = self.db.executor.audit_manager.query_audit_log(100, None);
                json!({
                    "total": self.db.executor.audit_manager.audit_log_count(),
                    "entries": entries,
                })
            }
            _ => {
                return jsonrpc::error_with_data(
                    req.id,
                    -32602,
                    &format!("Unknown resource: {}", uri),
                    json!({
                        "available_resources": ["pks://info", "pks://schema", "pks://audit"]
                    }),
                );
            }
        };

        jsonrpc::success(
            req.id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string_pretty(&content).unwrap_or_else(|_| content.to_string())
                }]
            }),
        )
    }

    /// prompts/list：列出所有提示模板
    pub fn handle_prompts_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "prompts": registry::mcp_prompts() }))
    }

    /// prompts/get：获取提示模板内容
    pub fn handle_prompts_get(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let name = req
            .params
            .as_ref()
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let args = req
            .params
            .as_ref()
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or(json!({}));

        let messages = match name {
            "search_similar" => self.prompt_search_similar(&args),
            "insert_and_remember" => self.prompt_insert_and_remember(&args),
            _ => {
                return jsonrpc::error_with_data(
                    req.id,
                    -32602,
                    &format!("Unknown prompt: {}", name),
                    json!({
                        "available_prompts": ["search_similar", "insert_and_remember"]
                    }),
                );
            }
        };

        jsonrpc::success(
            req.id,
            json!({
                "description": format!("Prompt: {}", name),
                "messages": messages
            }),
        )
    }
}
