/// MCP Server — JSON-RPC 2.0 over stdin/stdout
///
/// 实现 MCP 协议核心方法：
///   - initialize / initialized（握手）
///   - tools/list（列出所有工具）
///   - tools/call（调用工具 → DSQP 操作）
///   - resources/list + resources/read（表 schema / 统计信息）
///   - prompts/list + prompts/get（预设查询模板）
///
/// 传输层：stdio（stdin 逐行读 JSON，stdout 逐行写 JSON）
/// 零额外依赖，只用 serde_json + tokio。

use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

// ═══════════════════════════════════════════════════════════════════
// JSON-RPC 2.0 基础类型
// ═══════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    code: i64,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

fn success(id: Option<Value>, result: Value) -> JsonRpcResponse {
    JsonRpcResponse { jsonrpc: "2.0", id, result: Some(result), error: None }
}

fn error(id: Option<Value>, code: i64, message: &str) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(JsonRpcError { code, message: message.to_string(), data: None }),
    }
}

fn error_with_data(id: Option<Value>, code: i64, message: &str, data: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: None,
        error: Some(JsonRpcError { code, message: message.to_string(), data: Some(data) }),
    }
}

// ═══════════════════════════════════════════════════════════════════
// MCP Tool 定义
// ═══════════════════════════════════════════════════════════════════

fn mcp_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "dsqp_execute",
            "description": "执行任意 DSQP 操作（通用工具）。支持 insert/select/update/delete/upsert/aggregate/vector_search/text_search/hybrid_search/remember/recall/saga/pipeline 等全部 40+ 种操作。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": { "type": "string", "description": "DSQP 操作类型，如 select, insert, update, delete, vector_search, text_search, hybrid_search, saga, pipeline 等" },
                    "table": { "type": "string", "description": "目标表名" },
                    "data": { "description": "操作数据（insert/update 时使用，对象=单条，数组=批量）" },
                    "filters": { "type": "object", "description": "过滤条件，支持 $gt/$lt/$eq/$in/$regex 等运算符" },
                    "fields": { "type": "object", "description": "投影字段 {table: [field1, field2]}" },
                    "top_k": { "type": "integer", "description": "返回结果数量上限" },
                    "query_text": { "type": "string", "description": "全文检索查询文本" },
                    "vector": { "type": "array", "items": { "type": "number" }, "description": "向量搜索的查询向量" }
                },
                "required": ["operation", "table"]
            }
        }),
        json!({
            "name": "create_table",
            "description": "创建表（注册实体 schema）。定义表名、字段名、字段类型、主键等。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table_name": { "type": "string", "description": "表名" },
                    "fields": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "field_type": { "type": "string", "enum": ["i64", "f64", "string", "bool", "bytes"] },
                                "primary_key": { "type": "boolean" },
                                "nullable": { "type": "boolean" },
                                "index": { "type": "boolean" }
                            },
                            "required": ["name", "field_type"]
                        },
                        "description": "字段定义列表"
                    }
                },
                "required": ["table_name", "fields"]
            }
        }),
        json!({
            "name": "list_tables",
            "description": "列出所有已注册的表（entity）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "run_workflow",
            "description": "执行 Agentic 工作流（Saga 事务或 Pipeline）。AI Agent 通过一次调用触发多步操作，支持失败补偿（Saga）和条件路由（Pipeline）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["saga", "pipeline"], "description": "工作流模式：saga=事务补偿，pipeline=条件编排" },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "步骤名称" },
                                "operation": { "type": "string" },
                                "table": { "type": "string" },
                                "data": { "description": "操作数据" },
                                "filters": { "type": "object" },
                                "when": { "type": "string", "description": "条件表达式（pipeline 模式）" }
                            },
                            "required": ["name", "operation"]
                        },
                        "description": "工作流步骤列表"
                    },
                    "compensations": { "type": "object", "description": "Saga 补偿操作映射 {step_name: compensation_step}" },
                    "error_policy": { "type": "string", "enum": ["fail_fast", "continue", "retry"], "description": "Pipeline 错误处理策略" }
                },
                "required": ["mode", "steps"]
            }
        }),
        json!({
            "name": "get_stats",
            "description": "获取数据库统计信息：缓存命中率、表列表、内存使用等。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

fn mcp_resources() -> Vec<Value> {
    vec![
        json!({
            "uri": "pks://info",
            "name": "PKS-DB 信息",
            "description": "数据库版本、DSQP 协议版本、支持的操作列表",
            "mimeType": "application/json"
        }),
        json!({
            "uri": "pks://schema",
            "name": "表 Schema",
            "description": "所有已注册表的 schema 定义",
            "mimeType": "application/json"
        }),
    ]
}

fn mcp_prompts() -> Vec<Value> {
    vec![
        json!({
            "name": "search_similar",
            "description": "搜索相似文档（向量搜索 + 全文检索混合模式）",
            "arguments": [
                { "name": "table", "description": "目标表", "required": true },
                { "name": "query", "description": "查询文本", "required": true }
            ]
        }),
        json!({
            "name": "insert_and_remember",
            "description": "插入数据并同步存入 Agent 记忆",
            "arguments": [
                { "name": "table", "description": "目标表", "required": true },
                { "name": "data", "description": "要插入的数据", "required": true }
            ]
        }),
    ]
}

// ═══════════════════════════════════════════════════════════════════
// MCP Server
// ═══════════════════════════════════════════════════════════════════

pub struct McpServer {
    db: Arc<PksDb>,
}

impl McpServer {
    pub fn new(db: PksDb) -> Self {
        Self { db: Arc::new(db) }
    }

    /// 启动 MCP Server（stdio 模式，阻塞运行）
    pub fn serve(&self) {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let mut line = String::new();

        loop {
            line.clear();
            let bytes = stdin.lock().read_line(&mut line);
            match bytes {
                Ok(0) => break, // EOF
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let response = self.handle_raw(trimmed);
                    let json_str = serde_json::to_string(&response).unwrap();
                    let _ = writeln!(stdout, "{}", json_str);
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
    }

    /// 处理单条 JSON-RPC 请求，返回响应（pub 供 HTTP transport 调用）
    pub fn handle_raw(&self, raw: &str) -> JsonRpcResponse {
        let req: JsonRpcRequest = match serde_json::from_str(raw) {
            Ok(r) => r,
            Err(e) => return error(None, -32700, &format!("Parse error: {}", e)),
        };

        // notifications（无 id）不需要响应
        if req.id.is_none() && req.method == "notifications/initialized" {
            return success(None, json!(null));
        }

        match req.method.as_str() {
            "initialize" => self.handle_initialize(req),
            "initialized" => success(req.id, json!(null)),
            "tools/list" => self.handle_tools_list(req),
            "tools/call" => self.handle_tools_call(req),
            "resources/list" => self.handle_resources_list(req),
            "resources/read" => self.handle_resources_read(req),
            "prompts/list" => self.handle_prompts_list(req),
            "prompts/get" => self.handle_prompts_get(req),
            _ => error(req.id, -32601, &format!("Method not found: {}", req.method)),
        }
    }

    // ─────────────────────────────────────────────────────────────
    // initialize
    // ─────────────────────────────────────────────────────────────

    fn handle_initialize(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        success(req.id, json!({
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

    // ─────────────────────────────────────────────────────────────
    // tools/list
    // ─────────────────────────────────────────────────────────────

    fn handle_tools_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        success(req.id, json!({ "tools": mcp_tools() }))
    }

    // ─────────────────────────────────────────────────────────────
    // tools/call
    // ─────────────────────────────────────────────────────────────

    fn handle_tools_call(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let params = match req.params.as_ref() {
            Some(p) => p,
            None => return error(req.id, -32602, "Missing params"),
        };

        let tool_name = match params.get("name").and_then(|v| v.as_str()) {
            Some(n) => n,
            None => return error(req.id, -32602, "Missing tool name"),
        };

        let args = params.get("arguments").cloned().unwrap_or(json!({}));

        let result = match tool_name {
            "dsqp_execute" => self.call_dsqp(&args),
            "create_table" => self.call_create_table(&args),
            "list_tables" => self.call_list_tables(),
            "run_workflow" => self.call_run_workflow(&args),
            "get_stats" => self.call_get_stats(),
            _ => return error(req.id, -32602, &format!("Unknown tool: {}", tool_name)),
        };

        match result {
            Ok(text) => success(req.id, json!({
                "content": [{ "type": "text", "text": text }]
            })),
            Err(e) => error_with_data(req.id, -32000, "Tool execution failed", json!({ "error": e })),
        }
    }

    // ─────────────────────────────────────────────────────────────
    // resources/list & resources/read
    // ─────────────────────────────────────────────────────────────

    fn handle_resources_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        success(req.id, json!({ "resources": mcp_resources() }))
    }

    fn handle_resources_read(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let uri = req.params.as_ref()
            .and_then(|p| p.get("uri"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let content = match uri {
            "pks://info" => {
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
            "pks://schema" => {
                let tables = self.db.list_tables();
                let schemas: Vec<Value> = tables.iter().map(|t| {
                    json!({ "table": t, "status": "registered" })
                }).collect();
                json!({ "tables": schemas })
            }
            _ => return error(req.id, -32602, &format!("Unknown resource: {}", uri)),
        };

        success(req.id, json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&content).unwrap()
            }]
        }))
    }

    // ─────────────────────────────────────────────────────────────
    // prompts/list & prompts/get
    // ─────────────────────────────────────────────────────────────

    fn handle_prompts_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        success(req.id, json!({ "prompts": mcp_prompts() }))
    }

    fn handle_prompts_get(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        let name = req.params.as_ref()
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let args = req.params.as_ref()
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or(json!({}));

        let messages = match name {
            "search_similar" => {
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
            "insert_and_remember" => {
                let table = args.get("table").and_then(|v| v.as_str()).unwrap_or("default");
                vec![json!({
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!("请将数据插入表 {}，并同步存入 Agent 记忆以便后续回忆。", table)
                    }
                })]
            }
            _ => return error(req.id, -32602, &format!("Unknown prompt: {}", name)),
        };

        success(req.id, json!({
            "description": format!("Prompt: {}", name),
            "messages": messages
        }))
    }

    // ═══════════════════════════════════════════════════════════════
    // Tool 实现：将 MCP arguments → DsqpRequest → execute
    // ═══════════════════════════════════════════════════════════════

    /// dsqp_execute：通用 DSQP 操作
    fn call_dsqp(&self, args: &Value) -> Result<String, String> {
        let req = self.args_to_dsqp_request(args)?;
        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    /// create_table：创建表
    fn call_create_table(&self, args: &Value) -> Result<String, String> {
        let table_name = args.get("table_name")
            .and_then(|v| v.as_str())
            .ok_or("missing table_name")?;

        let fields_arr = args.get("fields")
            .and_then(|v| v.as_array())
            .ok_or("missing fields array")?;

        let mut fields = Vec::new();
        for f in fields_arr {
            let name = f.get("name").and_then(|v| v.as_str()).ok_or("field missing name")?;
            let ft_str = f.get("field_type").and_then(|v| v.as_str()).ok_or("field missing field_type")?;
            let field_type = match ft_str.to_lowercase().as_str() {
                "i64" | "int64" | "int" => crate::entity::FieldType::I64,
                "f64" | "float64" | "float" => crate::entity::FieldType::F64,
                "string" | "str" => crate::entity::FieldType::String,
                "bool" | "boolean" => crate::entity::FieldType::Bool,
                "bytes" | "binary" => crate::entity::FieldType::Bytes,
                _ => return Err(format!("unknown field_type: {}", ft_str)),
            };
            fields.push(crate::entity::FieldDef {
                name: name.to_string(),
                field_type,
                primary_key: f.get("primary_key").and_then(|v| v.as_bool()).unwrap_or(false),
                nullable: f.get("nullable").and_then(|v| v.as_bool()).unwrap_or(false),
                indexed: f.get("indexed").and_then(|v| v.as_bool()).unwrap_or(false),
                zone_map: f.get("zone_map").and_then(|v| v.as_bool()).unwrap_or(false),
                ..Default::default()
            });
        }

        let entity = EntityDef {
            table_name: table_name.to_string(),
            fields,
            ..Default::default()
        };

        self.db.create_table(entity).map_err(|e| e.to_string())?;
        Ok(json!({
            "status": "ok",
            "table": table_name,
            "fields": fields_arr.len()
        }).to_string())
    }

    /// list_tables：列出所有表
    fn call_list_tables(&self) -> Result<String, String> {
        let tables = self.db.list_tables();
        Ok(json!({ "tables": tables }).to_string())
    }

    /// run_workflow：执行 Saga 或 Pipeline 工作流
    fn call_run_workflow(&self, args: &Value) -> Result<String, String> {
        let mode = args.get("mode")
            .and_then(|v| v.as_str())
            .ok_or("missing mode (saga|pipeline)")?;

        let steps = args.get("steps")
            .and_then(|v| v.as_array())
            .ok_or("missing steps array")?;

        let table = steps.first()
            .and_then(|s| s.get("table"))
            .and_then(|v| v.as_str())
            .unwrap_or("default");

        // 构造 Saga 或 Pipeline 的 DSQP 请求
        let mut req = DsqpRequest {
            table: table.to_string(),
            ..Default::default()
        };

        match mode {
            "saga" => {
                req.operation = DsqpOperation::Saga;
                let saga_steps: Vec<crate::storage::saga::SagaStep> = steps.iter().map(|s| {
                    crate::storage::saga::SagaStep {
                        name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        operation: s.get("operation").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        table: s.get("table").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        filters: s.get("filters").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                        data: s.get("data").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                        vector: s.get("vector").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect()),
                        query_text: s.get("query_text").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    }
                }).collect();

                // 解析补偿操作
                if let Some(comps) = args.get("compensations").and_then(|v| v.as_object()) {
                    let mut compensations = HashMap::new();
                    for (k, v) in comps {
                        if let Ok(step) = serde_json::from_value::<crate::storage::saga::SagaStep>(v.clone()) {
                            compensations.insert(k.clone(), step);
                        }
                    }
                    req.compensations = compensations;
                }

                req.steps = saga_steps;
            }
            "pipeline" => {
                req.operation = DsqpOperation::Pipeline;
                let pipe_steps: Vec<crate::storage::pipeline::PipelineStep> = steps.iter().map(|s| {
                    crate::storage::pipeline::PipelineStep {
                        name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        operation: s.get("operation").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        table: s.get("table").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        filters: s.get("filters").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                        data: s.get("data").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                        when: s.get("when").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        retry: None,
                        repeat: None,
                        vector: None,
                        query_text: None,
                    }
                }).collect();

                req.pipeline_steps = pipe_steps;
                req.error_policy = args.get("error_policy").and_then(|v| v.as_str()).map(|s| s.to_string());
            }
            _ => return Err(format!("unknown workflow mode: {}", mode)),
        }

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    /// get_stats：获取数据库统计信息
    fn call_get_stats(&self) -> Result<String, String> {
        let cache = self.db.cache_stats();
        let tables = self.db.list_tables();
        Ok(json!({
            "tables": tables,
            "table_count": tables.len(),
            "cache": {
                "entries": cache.entries,
                "total_hits": cache.total_hits
            }
        }).to_string())
    }

    // ═══════════════════════════════════════════════════════════════
    // 辅助：将 MCP arguments 转为 DsqpRequest
    // ═══════════════════════════════════════════════════════════════

    fn args_to_dsqp_request(&self, args: &Value) -> Result<DsqpRequest, String> {
        let op_str = args.get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing operation")?;

        let operation = match op_str.to_lowercase().as_str() {
            "select" => DsqpOperation::Select,
            "insert" => DsqpOperation::Insert,
            "upsert" => DsqpOperation::Upsert,
            "update" => DsqpOperation::Update,
            "delete" => DsqpOperation::Delete,
            "aggregate" => DsqpOperation::Aggregate,
            "vector_search" | "vectorsearch" => DsqpOperation::VectorSearch,
            "text_search" | "textsearch" => DsqpOperation::TextSearch,
            "hybrid_search" | "hybridsearch" => DsqpOperation::HybridSearch,
            "observe" => DsqpOperation::Observe,
            "subscribe" => DsqpOperation::Subscribe,
            "remember" => DsqpOperation::Remember,
            "recall" => DsqpOperation::Recall,
            "saga" => DsqpOperation::Saga,
            "pipeline" => DsqpOperation::Pipeline,
            "dedup_check" => DsqpOperation::DedupCheck,
            "dedup_find" => DsqpOperation::DedupFind,
            "graph_add_edge" => DsqpOperation::GraphAddEdge,
            "graph_query_edge" => DsqpOperation::GraphQueryEdge,
            "graph_query_degree" => DsqpOperation::GraphQueryDegree,
            "graph_top_nodes" => DsqpOperation::GraphTopNodes,
            "kg_add_triple" => DsqpOperation::KgAddTriple,
            "kg_query" => DsqpOperation::KgQuery,
            "kg_path_query" => DsqpOperation::KgPathQuery,
            "kg_stats" => DsqpOperation::KgStats,
            "columnar_create" => DsqpOperation::ColumnarCreate,
            "columnar_insert" => DsqpOperation::ColumnarInsert,
            "columnar_scan" => DsqpOperation::ColumnarScan,
            "columnar_aggregate" => DsqpOperation::ColumnarAggregate,
            "columnar_filter" => DsqpOperation::ColumnarFilter,
            _ => return Err(format!("unknown operation: {}", op_str)),
        };

        let table = args.get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let data = args.get("data").cloned().unwrap_or(json!({}));
        let filters: HashMap<String, Value> = args.get("filters")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let fields: HashMap<String, Vec<String>> = args.get("fields")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        let mut req = DsqpRequest {
            operation,
            table,
            data,
            filters,
            fields,
            ..Default::default()
        };

        // 可选字段
        if let Some(top_k) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some(top_k as usize);
        }
        if let Some(qt) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(qt.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            req.vector = Some(vec.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect());
        }
        if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
            req.pagination = Some(crate::protocol::Pagination { limit, offset: 0 });
        }
        if let Some(offset) = args.get("offset").and_then(|v| v.as_u64()) {
            if let Some(ref mut pag) = req.pagination {
                pag.offset = offset;
            }
        }
        if let Some(threshold) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            req.score_threshold = Some(threshold as f32);
        }

        Ok(req)
    }
}
