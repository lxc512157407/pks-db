/// HTTP DSQP 协议处理
///
/// 提供 DSQP 协议的 HTTP 端点，支持同步和 SSE 流式响应。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use super::http_helpers::{json_response, sse_heartbeat_response, session_json_response};
use super::http_session::SessionManager;
use super::http_sse;
use super::server::McpServer;

/// POST /dsqp — 处理 DSQP 请求
///
/// 2025-11-25 Streamable HTTP:
///   - Accept: application/json → 同步 JSON 响应
///   - Accept: text/event-stream → SSE 流式响应
///   - 首次请求自动创建 session（返回 Mcp-Session-Id）
pub async fn handle_dsqp_post<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    {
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

    // 读取请求体
    let body_bytes = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": { "code": -32700, "message": "Body read error" }
                }),
            ));
        }
    };
    if body_bytes.len() > MAX_BODY_SIZE {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({
                "error": { "code": -32700, "message": format!("Exceeds {} bytes", MAX_BODY_SIZE) }
            }),
        ));
    }
    let body_str = match std::str::from_utf8(&body_bytes) {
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

    // 处理请求（单条或批量）
    let is_batch = body_str.trim_start().starts_with('[');

    if want_sse {
        // SSE 流式响应
        http_sse::build_sse_response(body_str, is_batch, server, &session_id, sessions)
    } else if is_batch {
        // 批量响应
        let responses = crate::mcp::http::handle_batch(body_str, server);
        Ok(session_json_response(StatusCode::OK, &responses, &session_id))
    } else {
        // 单条响应
        let response = server.handle_raw(body_str);
        let val = serde_json::to_value(&response)
            .unwrap_or_else(|_| json!({"error": "response serialization failed"}));
        Ok(json_response(StatusCode::OK, &val))
    }
}

/// GET /dsqp — SSE 连接（服务端推送 notifications）
pub async fn handle_dsqp_get_sse<B>(
    req: Request<B>,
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
    Ok(sse_heartbeat_response())
}

/// DELETE /dsqp — 关闭 session
pub async fn handle_dsqp_delete<B>(
    req: Request<B>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // H82 安全修复：与 handle_mcp_delete 一致，校验 session 存在性后再移除
    if session_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "missing Mcp-Session-Id header" }),
        ));
    }

    if !sessions.has(session_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "session not found or already closed" }),
        ));
    }

    sessions.remove(session_id);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "status": "closed" }),
    ))
}

/// GET /dsqp/events/:subscription_id — SSE 推送端点（设计延期占位）
///
/// SSE 推送逻辑暂未实现（P2）。当前系统无通知架构（McpServer 仅持有 Arc<PksDb>，
/// 无 pub/sub 或事件总线）。TODO 为设计提醒，非阻塞 bug。
pub async fn handle_sse_events<B>(
    _req: Request<B>,
    _server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    Ok(sse_heartbeat_response())
}
