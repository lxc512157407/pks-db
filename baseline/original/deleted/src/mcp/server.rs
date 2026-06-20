/// MCP Server 鈥?JSON-RPC 2.0 over stdin/stdout
///
/// 瀹炵幇 MCP 鍗忚鏍稿績鏂规硶锛?///   - initialize / initialized锛堟彙鎵嬶級
///   - tools/list锛堝垪鍑烘墍鏈夊伐鍏凤級
///   - tools/call锛堣皟鐢ㄥ伐鍏?鈫?DSQP 鎿嶄綔锛?///   - resources/list + resources/read锛堣〃 schema / 缁熻淇℃伅锛?///   - prompts/list + prompts/get锛堥璁炬煡璇㈡ā鏉匡級
///
/// 浼犺緭灞傦細stdio锛坰tdin 閫愯璇?JSON锛宻tdout 閫愯鍐?JSON锛?/// 闆堕澶栦緷璧栵紝鍙敤 serde_json + tokio銆?
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// JSON-RPC 2.0 鍩虹绫诲瀷
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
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

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// MCP Tool 瀹氫箟
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
fn mcp_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "dsqp_execute",
            "description": "鎵ц浠绘剰 DSQP 鎿嶄綔锛堥€氱敤宸ュ叿锛夈€傛敮鎸?insert/select/update/delete/upsert/aggregate/vector_search/text_search/hybrid_search/remember/recall/saga/pipeline 绛夊叏閮?40+ 绉嶆搷浣溿€?,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "operation": { "type": "string", "description": "DSQP 鎿嶄綔绫诲瀷锛屽 select, insert, update, delete, vector_search, text_search, hybrid_search, saga, pipeline 绛? },
                    "table": { "type": "string", "description": "鐩爣琛ㄥ悕" },
                    "data": { "description": "鎿嶄綔鏁版嵁锛坕nsert/update 鏃朵娇鐢紝瀵硅薄=鍗曟潯锛屾暟缁?鎵归噺锛? },
                    "filters": { "type": "object", "description": "杩囨护鏉′欢锛屾敮鎸?$gt/$lt/$eq/$in/$regex 绛夎繍绠楃" },
                    "fields": { "type": "object", "description": "鎶曞奖瀛楁 {table: [field1, field2]}" },
                    "top_k": { "type": "integer", "description": "杩斿洖缁撴灉鏁伴噺涓婇檺" },
                    "query_text": { "type": "string", "description": "鍏ㄦ枃妫€绱㈡煡璇㈡枃鏈? },
                    "vector": { "type": "array", "items": { "type": "number" }, "description": "鍚戦噺鎼滅储鐨勬煡璇㈠悜閲? }
                },
                "required": ["operation", "table"]
            }
        }),
        json!({
            "name": "create_table",
            "description": "鍒涘缓琛紙娉ㄥ唽瀹炰綋 schema锛夈€傚畾涔夎〃鍚嶃€佸瓧娈靛悕銆佸瓧娈电被鍨嬨€佷富閿瓑銆?,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table_name": { "type": "string", "description": "琛ㄥ悕" },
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
                        "description": "瀛楁瀹氫箟鍒楄〃"
                    }
                },
                "required": ["table_name", "fields"]
            }
        }),
        json!({
            "name": "list_tables",
            "description": "鍒楀嚭鎵€鏈夊凡娉ㄥ唽鐨勮〃锛坋ntity锛夈€?,
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "run_workflow",
            "description": "鎵ц Agentic 宸ヤ綔娴侊紙Saga 浜嬪姟鎴?Pipeline锛夈€侫I Agent 閫氳繃涓€娆¤皟鐢ㄨЕ鍙戝姝ユ搷浣滐紝鏀寔澶辫触琛ュ伩锛圫aga锛夊拰鏉′欢璺敱锛圥ipeline锛夈€?,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["saga", "pipeline"], "description": "宸ヤ綔娴佹ā寮忥細saga=浜嬪姟琛ュ伩锛宲ipeline=鏉′欢缂栨帓" },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "姝ラ鍚嶇О" },
                                "operation": { "type": "string" },
                                "table": { "type": "string" },
                                "data": { "description": "鎿嶄綔鏁版嵁" },
                                "filters": { "type": "object" },
                                "when": { "type": "string", "description": "鏉′欢琛ㄨ揪寮忥紙pipeline 妯″紡锛? }
                            },
                            "required": ["name", "operation"]
                        },
                        "description": "宸ヤ綔娴佹楠ゅ垪琛?
                    },
                    "compensations": { "type": "object", "description": "Saga 琛ュ伩鎿嶄綔鏄犲皠 {step_name: compensation_step}" },
                    "error_policy": { "type": "string", "enum": ["fail_fast", "continue", "retry"], "description": "Pipeline 閿欒澶勭悊绛栫暐" }
                },
                "required": ["mode", "steps"]
            }
        }),
        json!({
            "name": "get_stats",
            "description": "鑾峰彇鏁版嵁搴撶粺璁′俊鎭細缂撳瓨鍛戒腑鐜囥€佽〃鍒楄〃銆佸唴瀛樹娇鐢ㄧ瓑銆?,
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

fn mcp_resources() -> Vec<Value> {
    vec![
        json!({
            "uri": "pks://info",
            "name": "PKS-DB 淇℃伅",
            "description": "鏁版嵁搴撶増鏈€丏SQP 鍗忚鐗堟湰銆佹敮鎸佺殑鎿嶄綔鍒楄〃",
            "mimeType": "application/json"
        }),
        json!({
            "uri": "pks://schema",
            "name": "琛?Schema",
            "description": "鎵€鏈夊凡娉ㄥ唽琛ㄧ殑 schema 瀹氫箟",
            "mimeType": "application/json"
        }),
    ]
}

fn mcp_prompts() -> Vec<Value> {
    vec![
        json!({
            "name": "search_similar",
            "description": "鎼滅储鐩镐技鏂囨。锛堝悜閲忔悳绱?+ 鍏ㄦ枃妫€绱㈡贩鍚堟ā寮忥級",
            "arguments": [
                { "name": "table", "description": "鐩爣琛?, "required": true },
                { "name": "query", "description": "鏌ヨ鏂囨湰", "required": true }
            ]
        }),
        json!({
            "name": "insert_and_remember",
            "description": "鎻掑叆鏁版嵁骞跺悓姝ュ瓨鍏?Agent 璁板繂",
            "arguments": [
                { "name": "table", "description": "鐩爣琛?, "required": true },
                { "name": "data", "description": "瑕佹彃鍏ョ殑鏁版嵁", "required": true }
            ]
        }),
    ]
}

// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?// MCP Server
// 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
pub struct McpServer {
    db: Arc<PksDb>,
}

impl McpServer {
    pub fn new(db: PksDb) -> Self {
        Self { db: Arc::new(db) }
    }

    /// 鍚姩 MCP Server锛坰tdio 妯″紡锛岄樆濉炶繍琛岋級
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

    /// 澶勭悊鍗曟潯 JSON-RPC 璇锋眰锛岃繑鍥炲搷搴旓紙pub 渚?HTTP transport 璋冪敤锛?    pub fn handle_raw(&self, raw: &str) -> JsonRpcResponse {
        let req: JsonRpcRequest = match serde_json::from_str(raw) {
            Ok(r) => r,
            Err(e) => return error(None, -32700, &format!("Parse error: {}", e)),
        };

        // notifications锛堟棤 id锛変笉闇€瑕佸搷搴?        if req.id.is_none() && req.method == "notifications/initialized" {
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

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // initialize
    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // tools/list
    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    fn handle_tools_list(&self, req: JsonRpcRequest) -> JsonRpcResponse {
        success(req.id, json!({ "tools": mcp_tools() }))
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // tools/call
    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // resources/list & resources/read
    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
                        "BM25 鍏ㄦ枃妫€绱?, "HNSW 鍚戦噺鎼滅储", "娣峰悎妫€绱?(RRF)",
                        "Agent Memory", "Saga 浜嬪姟", "Pipeline 宸ヤ綔娴?,
                        "KG 鐭ヨ瘑鍥捐氨", "Graph Stream", "Zone Map + Aeris Filter",
                        "WAL Group Commit", "SM4-GCM 淇″垱鍔犲瘑"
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

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
    // prompts/list & prompts/get
    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
                            "璇峰湪琛?{} 涓悳绱笌 \"{}\" 鏈€鐩稿叧鐨勭粨鏋滐紝鍚屾椂浣跨敤鍚戦噺鎼滅储鍜屽叏鏂囨绱紝杩斿洖 top-10銆?,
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
                        "text": format!("璇峰皢鏁版嵁鎻掑叆琛?{}锛屽苟鍚屾瀛樺叆 Agent 璁板繂浠ヤ究鍚庣画鍥炲繂銆?, table)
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

    // 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?    // Tool 瀹炵幇锛氬皢 MCP arguments 鈫?DsqpRequest 鈫?execute
    // 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
    /// dsqp_execute锛氶€氱敤 DSQP 鎿嶄綔
    fn call_dsqp(&self, args: &Value) -> Result<String, String> {
        let req = self.args_to_dsqp_request(args)?;
        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    /// create_table锛氬垱寤鸿〃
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

    /// list_tables锛氬垪鍑烘墍鏈夎〃
    fn call_list_tables(&self) -> Result<String, String> {
        let tables = self.db.list_tables();
        Ok(json!({ "tables": tables }).to_string())
    }

    /// run_workflow锛氭墽琛?Saga 鎴?Pipeline 宸ヤ綔娴?    fn call_run_workflow(&self, args: &Value) -> Result<String, String> {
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

        // 鏋勯€?Saga 鎴?Pipeline 鐨?DSQP 璇锋眰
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

                // 瑙ｆ瀽琛ュ伩鎿嶄綔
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

    /// get_stats锛氳幏鍙栨暟鎹簱缁熻淇℃伅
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

    // 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?    // 杈呭姪锛氬皢 MCP arguments 杞负 DsqpRequest
    // 鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺愨晲鈺?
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

        // 鍙€夊瓧娈?        if let Some(top_k) = args.get("top_k").and_then(|v| v.as_u64()) {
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
