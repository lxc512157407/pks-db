//! MCP HTTP 响应构建辅助函数
//!
//! 从 http.rs 拆分，集中管理 HTTP 响应构造逻辑（JSON / SSE / 错误）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

/// GET /health — 健康检查响应
pub fn health_response() -> Response<Full<Bytes>> {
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

/// GET /healthz — K8s liveness probe（无 auth，始终返回 ok）
pub(super) fn k8s_healthz_response() -> Response<Full<Bytes>> {
    json_response(StatusCode::OK, &json!({ "status": "ok" }))
}

/// GET /readyz — K8s readiness probe（无 auth，检查 storage + Raft 是否已初始化）
pub(super) fn k8s_readyz_response(server: &crate::mcp::server::McpServer) -> Response<Full<Bytes>> {
    // Phase 3a: 简化 readiness 检查。
    // - 分布式模式：检查 runtime 是否已初始化
    // - 本地/计算节点模式：HTTP 服务启动即视为 ready
    let ready = if server.db.is_distributed() {
        server.db.distributed().is_some()
    } else {
        true
    };
    let status = if ready { "ready" } else { "not_ready" };
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(code, &json!({ "status": status }))
}

/// SSE 心跳响应（text/event-stream）
pub fn sse_heartbeat_response() -> Response<Full<Bytes>> {
    let body = "event: ping\ndata: {}\n\n";
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from(body.to_string()))))
}

/// 格式化 SSE event（自 http_sse.rs 迁入——收割时该文件删除，admin 导入
/// 流式进度仍在用此格式化；SSE 标准格式：event/data 逐行 + 空行结束）。
pub fn format_sse_event(event: &str, data: &str) -> String {
    let data_lines: Vec<&str> = data.split('\n').collect();
    let mut result = format!("event: {}\n", event);
    for line in data_lines {
        result.push_str(&format!("data: {}\n", line));
    }
    result.push('\n');
    result
}

/// 401 未授权响应
pub fn unauthorized_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({
            "error": "Unauthorized",
            "message": "Missing or invalid API key. Set Authorization: Bearer <key>"
        }),
    )
}

/// 404 响应
pub fn not_found_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({
            "error": "Not Found",
            "available_endpoints": ["/mcp", "/health"]
        }),
    )
}

/// 429 速率限制响应
pub(super) fn rate_limited_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": -32000, "message": "Too many requests. Please retry later." }
        }),
    )
}

/// JSON 响应（无 session）
pub fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}

/// JSON 响应（带 Mcp-Session-Id header）
pub fn session_json_response(
    status: StatusCode,
    body: &serde_json::Value,
    session_id: &str,
) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", session_id)
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}
