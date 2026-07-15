/// HTTP DSQP 协议处理
///
/// 提供 DSQP 协议的 HTTP 端点，支持同步和 SSE 流式响应。
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use super::http_helpers::{json_response, not_found_response, session_json_response};
use super::http_session::SessionManager;
use super::http_sse;
use super::server::McpServer;

/// POST /dsqp — 处理 DSQP 请求
///
/// 2025-11-25 Streamable HTTP:
///   - Accept: application/json → 同步 JSON 响应
///   - Accept: text/event-stream → SSE 流式响应
///   - 首次请求自动创建 session（返回 Mcp-Session-Id）
pub async fn handle_dsqp_post(
    req: Request<Incoming>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

    // 先提取 headers（collect 会 move req）
    let accept = req
        .headers()
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let want_sse = accept.contains("text/event-stream");

    // 检查 Content-Length 是否超过上限（防止内存耗尽）
    if let Some(content_len) = req.headers().get("content-length") {
        if let Ok(len_str) = content_len.to_str() {
            if let Ok(len) = len_str.parse::<usize>() {
                if len > MAX_BODY_SIZE {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({
                            "error": { "code": -32700, "message": format!("Body too large: {} bytes (max {})", len, MAX_BODY_SIZE) }
                        }),
                    ));
                }
            }
        }
    }

    let session_id = crate::mcp::http::extract_or_create_session(&req, sessions);

    // 流式读取 body：累计超过上限立即拒绝，避免 collect() 先聚合完整请求体
    let mut body = Vec::new();
    let mut incoming = req.into_body();
    while let Some(frame_result) = incoming.frame().await {
        let frame = match frame_result {
            Ok(frame) => frame,
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({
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
                    "error": { "code": -32700, "message": "Invalid UTF-8" }
                }),
            ));
        }
    };

    let response = server.handle_raw(body_str);
    let val = serde_json::to_value(&response)
        .unwrap_or_else(|_| json!({"error": "response serialization failed"}));

    if want_sse {
        // SSE 流式响应（通知后续可能推送）
        Ok(session_json_response(StatusCode::OK, &val, &session_id))
    } else {
        // 同步 JSON 响应
        Ok(json_response(StatusCode::OK, &val))
    }
}

/// GET /dsqp — SSE 连接（服务端推送 notifications）
pub async fn handle_dsqp_get_sse(
    req: Request<Incoming>,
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

    // SSE 心跳响应（后续可扩展为真·推送通道）
    Ok(http_sse::sse_heartbeat_response())
}

/// DELETE /dsqp — 关闭 session
pub async fn handle_dsqp_delete(
    req: Request<Incoming>,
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

/// GET /dsqp/events/:subscription_id — SSE 推送端点（占位实现）
pub async fn handle_sse_events(
    _req: Request<Incoming>,
    _server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // TODO: 实现 SSE 推送逻辑
    Ok(http_sse::sse_heartbeat_response())
}
