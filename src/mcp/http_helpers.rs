//! MCP HTTP 响应构建辅助函数
//!
//! 从 http.rs 拆分，集中管理 HTTP 响应构造逻辑（JSON / SSE / 错误）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

/// GET /health — 健康检查响应
pub(super) fn health_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::OK,
        &json!({
            "status": "ok",
            "server": "pks-db-mcp",
            "version": env!("CARGO_PKG_VERSION"),
            "protocolVersion": "2025-11-25"
        }),
    )
}

/// SSE 心跳响应（text/event-stream）
pub(super) fn sse_heartbeat_response() -> Response<Full<Bytes>> {
    let body = "event: ping\ndata: {}\n\n";
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .header("Access-Control-Allow-Origin", "*")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from(body.to_string()))))
}

/// 401 未授权响应
pub(super) fn unauthorized_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({
            "error": "Unauthorized",
            "message": "Missing or invalid API key. Set Authorization: Bearer <key>"
        }),
    )
}

/// 404 响应
pub(super) fn not_found_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({
            "error": "Not Found",
            "available_endpoints": ["/mcp", "/health"]
        }),
    )
}

/// JSON 响应（无 session）
pub(super) fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "POST, GET, DELETE, OPTIONS")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Accept, Mcp-Session-Id, Authorization",
        )
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}

/// JSON 响应（带 Mcp-Session-Id header）
pub(super) fn session_json_response(
    status: StatusCode,
    body: &serde_json::Value,
    session_id: &str,
) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", session_id)
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "POST, GET, DELETE, OPTIONS")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Accept, Mcp-Session-Id, Authorization",
        )
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}
