/// HTTP MCP (Model Context Protocol) 处理
///
/// 提供 MCP 协议的 HTTP 端点，用于 AI Agent 与数据库交互。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use super::http_helpers::{json_response, session_json_response, sse_heartbeat_response};
use super::http_session::SessionManager;
use super::http_sse;
use super::server::McpServer;

/// POST /mcp — 处理 MCP JSON-RPC 请求（AI Agent专用）
///
/// 这是一个"极薄适配器"：解包 MCP 协议外壳，提取内部 DSQP/SQL 载荷，
/// 然后路由到统一的内核执行器。不负责"嗅探"内容格式，完全依赖 AI 填写的 protocol 字段。
pub async fn handle_mcp_post(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

    // 复用现有的 MCP JSON-RPC 处理逻辑
    let accept = req
        .headers()
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let want_sse = accept.contains("text/event-stream");

    // 检查 Content-Length
    if let Some(content_len) = req.headers().get("content-length") {
        if let Ok(len_str) = content_len.to_str() {
            if let Ok(len) = len_str.parse::<usize>() {
                if len > MAX_BODY_SIZE {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({
                            "jsonrpc": "2.0", "id": null,
                            "error": { "code": -32700, "message": format!("Body too large: {} bytes (max {})", len, MAX_BODY_SIZE) }
                        }),
                    ));
                }
            }
        }
    }

    let session_id = crate::mcp::http::extract_or_create_session(&req, sessions);

    // 读取请求体
    let mut body = Vec::new();
    let mut incoming = req.into_body();
    while let Some(frame_result) = incoming.frame().await {
        let frame = match frame_result {
            Ok(frame) => frame,
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "jsonrpc": "2.0", "id": null,
                        "error": { "code": -32700, "message": format!("Body read error: {}", e) }
                    }),
                ));
            }
        };
        if let Some(chunk) = frame.data_ref() {
            if body.len().saturating_add(chunk.len()) > MAX_BODY_SIZE {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "jsonrpc": "2.0", "id": null,
                        "error": { "code": -32700, "message": format!("Exceeds {} bytes", MAX_BODY_SIZE) }
                    }),
                ));
            }
            body.extend_from_slice(chunk);
        }
    }

    let body_str = match std::str::from_utf8(&body) {
        Ok(s) => s,
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": "Invalid UTF-8" }
                }),
            ));
        }
    };

    // 处理请求（单条或批量）
    let is_batch = body_str.trim_start().starts_with('[');

    if want_sse {
        // SSE 流式响应
        http_sse::build_sse_response(body_str, is_batch, server, &session_id)
    } else if is_batch {
        // 批量响应
        let responses = crate::mcp::http::handle_batch(body_str, server);
        Ok(session_json_response(
            StatusCode::OK,
            &responses,
            &session_id,
        ))
    } else {
        // 单条响应
        let response = server.handle_raw(body_str);
        let val = serde_json::to_value(&response)
            .unwrap_or_else(|_| json!({"error": "response serialization failed"}));
        Ok(session_json_response(StatusCode::OK, &val, &session_id))
    }
}

/// GET /mcp — SSE 连接（AI Agent通知流）
pub async fn handle_mcp_get_sse(
    req: Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if !sessions.has(session_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({
                "error": "Session not found"
            }),
        ));
    }

    Ok(sse_heartbeat_response())
}

/// DELETE /mcp — 关闭 AI Agent session
pub async fn handle_mcp_delete(
    req: Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    sessions.remove(session_id);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "status": "closed" }),
    ))
}
