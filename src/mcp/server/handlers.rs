/// JSON-RPC 方法处理器：initialize / tools / resources / prompts
use serde_json::{json, Value};

use super::jsonrpc::{self, JsonRpcRequest, JsonRpcResponse};
use super::registry;

impl super::McpServer {
    /// initialize：MCP 握手（2025-11-25 协议版本 + DSQP v1.5）
    pub fn handle_initialize(&self, req: JsonRpcRequest) -> JsonRpcResponse {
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
                    "dsqp_supported_operations": [
                        "insert", "query", "update", "delete",
                        "transact", "memory", "watch", "graph", "actuate"
                    ],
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
                )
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
                )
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
                )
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
                let entries = crate::protocol::audit_log::query_audit_log(100, None);
                json!({
                    "total": crate::protocol::audit_log::audit_log_count(),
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
                )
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

    /// 构建 pks://info 资源内容
    fn resource_info(&self) -> Value {
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "dsqp_version": "1.5",
            "dsqp_operations": ["insert", "query", "update", "delete", "transact", "memory", "watch", "graph", "actuate"],
            "internal_operations_count": 60,
            "storage_engines": ["bitcask", "pax", "columnar"],
            "features": [
                "BM25 全文检索", "HNSW 向量搜索", "混合检索 (RRF)",
                "Agent Memory", "Saga 事务", "Pipeline 工作流",
                "KG 知识图谱", "Graph Stream", "Zone Map + Aeris Filter",
                "WAL Group Commit", "SM4-GCM 信创加密"
            ]
        })
    }

    /// 构建 pks://schema 资源内容（包含完整表结构元信息）
    fn resource_schema(&self) -> Value {
        let tables = crate::entity::list_entities();
        let schemas: Vec<Value> = tables
            .iter()
            .map(|t| {
                if let Some(entity) = crate::entity::get_entity(t) {
                    let fields: Vec<Value> = entity
                        .fields
                        .iter()
                        .map(|f| {
                            json!({
                                "name": f.name,
                                "type": f.field_type,
                                "primary_key": f.primary_key,
                                "nullable": f.nullable,
                                "indexed": f.indexed,
                                "zone_map": f.zone_map,
                                "sensitive": f.sensitive,
                                "hidden": f.hidden
                            })
                        })
                        .collect();
                    json!({
                        "table": t,
                        "fields": fields,
                        "primary_key": entity.primary_key().map(|pk| pk.name.clone()),
                    })
                } else {
                    json!({ "table": t, "fields": [], "status": "no_schema" })
                }
            })
            .collect();
        json!({ "tables": schemas })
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
                )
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

    /// search_similar 提示模板
    fn prompt_search_similar(&self, args: &Value) -> Vec<Value> {
        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        vec![json!({
            "role": "user",
            "content": {
                "type": "text",
                "text": format!(
                    "请在表 {} 中搜索与 \"{}\" 最相关的结果，同时使用向量搜索和全文检索，返回 top-10。",
                    table, query
                )
            }
        })]
    }

    /// insert_and_remember 提示模板
    fn prompt_insert_and_remember(&self, args: &Value) -> Vec<Value> {
        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        vec![json!({
            "role": "user",
            "content": {
                "type": "text",
                "text": format!("请将数据插入表 {}，并同步存入 Agent 记忆以便后续回忆。", table)
            }
        })]
    }
}
