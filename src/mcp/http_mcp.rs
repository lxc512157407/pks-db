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
pub async fn handle_mcp_post<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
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
    let body_bytes = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": "Body read error" }
                }),
            ));
        }
    };
    if body_bytes.len() > MAX_BODY_SIZE {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &json!({
                "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("Body too large: exceeds {} bytes", MAX_BODY_SIZE) }
            }),
        ));
    }
    let body_str = match std::str::from_utf8(&body_bytes) {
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

    // 分布式 LeaderRedirect：Follower 收到写请求时返回 307 重定向到 Leader
    if let Some(redirect) = crate::mcp::http::check_leader_redirect(server, body_str) {
        return Ok(redirect);
    }

    // 处理请求（单条或批量）
    let is_batch = body_str.trim_start().starts_with('[');

    if want_sse {
        // SSE 流式响应
        http_sse::build_sse_response(body_str, is_batch, server, &session_id, sessions)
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
pub async fn handle_mcp_get_sse<B>(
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

    Ok(sse_heartbeat_response())
}

/// DELETE /mcp — 关闭 AI Agent session
///
/// H82 安全修复：校验 session 存在性后再移除。原实现无条件返回 "closed"，
/// 即使 session 不存在或 ID 被伪造也返回成功，存在被用于关闭他人 session 的 DoS 风险。
pub async fn handle_mcp_delete<B>(
    req: Request<B>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let session_id = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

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
