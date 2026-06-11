/// JSON-RPC 方法处理器：initialize / tools / resources / prompts

use serde_json::{json, Value};

use super::jsonrpc::{self, JsonRpcRequest, JsonRpcResponse};
use super::registry;

impl super::McpServer {
    /// initialize：MCP 握手
    pub fn handle_initialize(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "listChanged": false },
                "prompts": { "listChanged": false }
            },
            "serverInfo": {
                "name": "pks-db",
                "version": env!("CARGO_PKG_VERSION")
            }
        }))
    }

    /// tools/list：列出所有工具
    pub fn handle_tools_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "tools": registry::mcp_tools() }))
    }

    /// tools/call：调用工具
    pub fn handle_tools_call(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let params = match req.params.as_ref() {
            Some(p) => p,
            None => return jsonrpc::error(req.id, -32602, "Missing params"),
        };

        let tool_name = match params.get("name").and_then(|v| v.as_str()) {
            Some(n) => n,
            None => return jsonrpc::error(req.id, -32602, "Missing tool name"),
        };

        let args = params.get("arguments").cloned().unwrap_or(json!({}));

        let result = match tool_name {
            "dsqp_execute" => self.call_dsqp(&args),
            "create_table" => self.call_create_table(&args),
            "list_tables" => self.call_list_tables(),
            "run_workflow" => self.call_run_workflow(&args),
            "get_stats" => self.call_get_stats(),
            _ => return jsonrpc::error(req.id, -32602, &format!("Unknown tool: {}", tool_name)),
        };

        match result {
            Ok(text) => jsonrpc::success(req.id, json!({
                "content": [{ "type": "text", "text": text }]
            })),
            Err(e) => jsonrpc::error_with_data(
                req.id, -32000, "Tool execution failed", json!({ "error": e }),
            ),
        }
    }

    /// resources/list：列出所有资源
    pub fn handle_resources_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "resources": registry::mcp_resources() }))
    }

    /// resources/read：读取资源内容
    pub fn handle_resources_read(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let uri = req.params.as_ref()
            .and_then(|p| p.get("uri"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let content = match uri {
            "pks://info" => self.resource_info(),
            "pks://schema" => self.resource_schema(),
            _ => return jsonrpc::error(req.id, -32602, &format!("Unknown resource: {}", uri)),
        };

        jsonrpc::success(req.id, json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&content).unwrap()
            }]
        }))
    }

    /// 构建 pks://info 资源内容
    fn resource_info(&self) -> Value {
        let operations: Vec<&str> = vec![
            "select", "insert", "upsert", "update", "delete", "aggregate",
            "vector_search", "text_search", "hybrid_search",
            "observe", "actuate", "subscribe", "remember", "recall",
            "saga", "pipeline", "call", "begin", "commit", "rollback",
            "dedup_check", "dedup_find",
            "graph_add_edge", "graph_query_edge", "graph_query_degree", "graph_top_nodes",
            "alt_index_build", "alt_index_lookup", "alt_index_stats",
            "camal_tune", "camal_status",
            "kg_add_triple", "kg_query", "kg_path_query", "kg_transitive_closure", "kg_forward_reason", "kg_stats",
            "columnar_create", "columnar_insert", "columnar_scan", "columnar_aggregate", "columnar_filter",
        ];
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": "DSQP",
            "protocol_version": "0.5",
            "storage_engines": ["bitcask", "pax", "columnar"],
            "total_operations": operations.len(),
            "operations": operations,
            "features": [
                "BM25 全文检索", "HNSW 向量搜索", "混合检索 (RRF)",
                "Agent Memory", "Saga 事务", "Pipeline 工作流",
                "KG 知识图谱", "Graph Stream", "Zone Map + Aeris Filter",
                "WAL Group Commit", "SM4-GCM 信创加密"
            ]
        })
    }

    /// 构建 pks://schema 资源内容
    fn resource_schema(&self) -> Value {
        let tables = self.db.list_tables();
        let schemas: Vec<Value> = tables.iter().map(|t| {
            json!({ "table": t, "status": "registered" })
        }).collect();
        json!({ "tables": schemas })
    }

    /// prompts/list：列出所有提示模板
    pub fn handle_prompts_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        jsonrpc::success(req.id, json!({ "prompts": registry::mcp_prompts() }))
    }

    /// prompts/get：获取提示模板内容
    pub fn handle_prompts_get(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let name = req.params.as_ref()
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let args = req.params.as_ref()
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or(json!({}));

        let messages = match name {
            "search_similar" => self.prompt_search_similar(&args),
            "insert_and_remember" => self.prompt_insert_and_remember(&args),
            _ => return jsonrpc::error(req.id, -32602, &format!("Unknown prompt: {}", name)),
        };

        jsonrpc::success(req.id, json!({
            "description": format!("Prompt: {}", name),
            "messages": messages
        }))
    }

    /// search_similar 提示模板
    fn prompt_search_similar(&self, args: &Value) -> Vec<Value> {
        let table = args.get("table").and_then(|v| v.as_str()).unwrap_or("default");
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
        let table = args.get("table").and_then(|v| v.as_str()).unwrap_or("default");
        vec![json!({
            "role": "user",
            "content": {
                "type": "text",
                "text": format!("请将数据插入表 {}，并同步存入 Agent 记忆以便后续回忆。", table)
            }
        })]
    }
}
