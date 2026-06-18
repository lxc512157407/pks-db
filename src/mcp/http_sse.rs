//! MCP SSE (Server-Sent Events) 响应构建 — 2025-11-25 Streamable HTTP
//!
//! 当客户端发送 Accept: text/event-stream 时，构建 SSE 流式响应。
//! SSE 格式：
//!   event: message
//!   data: {"jsonrpc":"2.0",...}
//!
//! 当前实现：将 JSON-RPC 响应包装为单个 SSE event 返回。
//! 后续可扩展为分块流式（大数据集分批推送）。

use super::server::McpServer;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

/// 构建 SSE 流式响应
///
/// 将单条或批量 JSON-RPC 请求的结果包装为 SSE event 格式返回。
/// 响应 Content-Type 为 text/event-stream，包含 Mcp-Session-Id header。
///
/// H82 修复：校验 session_id 是否存在于 SESSIONS 中，防止 SSE 连接劫持。
pub fn build_sse_response(
    body_str: &str,
    is_batch: bool,
    server: &McpServer,
    session_id: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // H82: 校验 session 是否有效
    let session_mgr = super::http_session::SessionManager::new();
    if !session_mgr.has(session_id) {
        return Ok(Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from(
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"Invalid or missing session ID"}}"#,
            )))
            .unwrap());
    }
    let sse_body = if is_batch {
        build_batch_sse(body_str, server)
    } else {
        build_single_sse(body_str, server)
    };

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Mcp-Session-Id", session_id)
        .header("Access-Control-Allow-Origin", "*")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Accept, Mcp-Session-Id",
        )
        .body(Full::new(Bytes::from(sse_body)))
        .unwrap())
}

/// 构建单条请求的 SSE 响应体
fn build_single_sse(body_str: &str, server: &McpServer) -> String {
    let response = server.handle_raw(body_str);
    let json_str = serde_json::to_string(&response).unwrap_or_default();
    format_sse_event("message", &json_str)
}

/// 构建批量请求的 SSE 响应体
fn build_batch_sse(body_str: &str, server: &McpServer) -> String {
    let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
        Ok(arr) => arr,
        Err(e) => {
            let err = serde_json::json!({
                "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
            return format_sse_event("message", &err.to_string());
        }
    };

    let mut body = String::new();
    for req in &requests {
        let response = server.handle_raw(&req.to_string());
        let json_str = serde_json::to_string(&response).unwrap_or_default();
        body.push_str(&format_sse_event("message", &json_str));
    }
    body
}

/// 格式化 SSE event
///
/// SSE 标准格式：
///   event: <event_type>\n
///   data: <payload>\n\n
pub fn format_sse_event(event: &str, data: &str) -> String {
    // 多行 data 需要逐行加 data: 前缀
    let data_lines: Vec<&str> = data.split('\n').collect();
    let mut result = format!("event: {}\n", event);
    for line in data_lines {
        result.push_str(&format!("data: {}\n", line));
    }
    result.push('\n'); // 空行结束 event
    result
}
