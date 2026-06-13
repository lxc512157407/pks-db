/// MCP Streamable HTTP Transport — 2025-11-25 协议
///
/// 实现 MCP Streamable HTTP 传输层（替代旧版 HTTP+SSE 双端点模式）：
///   POST /mcp          → JSON-RPC 请求（单条或批量）
///     - Accept: application/json → 同步 JSON 响应
///     - Accept: text/event-stream → SSE 流式响应
///   GET  /mcp          → SSE 连接（服务端推送 notifications）
///   DELETE /mcp        → 关闭 session
///   GET  /health       → 健康检查
///
/// 2025-11-25 新增：
///   - Mcp-Session-Id header 管理
///   - SSE 流式响应（text/event-stream）
///   - 会话创建与关闭
///   - CORS 支持
///
/// 用法：pks-db --mcp-http 0.0.0.0:3000
use crate::engine::PksDb;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

use super::http_session::SessionManager;
use super::http_sse;
use super::server::McpServer;

/// 启动 MCP Streamable HTTP Server（阻塞运行）
pub async fn serve_http(
    db: PksDb,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(McpServer::new(db));
    let sessions = Arc::new(SessionManager::new());
    let listener = TcpListener::bind(addr).await?;

    eprintln!(
        "PKS-DB MCP Server (Streamable HTTP) listening on http://{}",
        addr
    );
    eprintln!("  POST /mcp     → JSON-RPC MCP requests (JSON/SSE)");
    eprintln!("  GET  /mcp     → SSE notification stream");
    eprintln!("  DELETE /mcp   → Close session");
    eprintln!("  GET  /health  → Health check");

    loop {
        let (stream, _remote) = listener.accept().await?;
        let io = TokioIo::new(stream);
        let server = Arc::clone(&server);
        let sessions = Arc::clone(&sessions);

        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let server = Arc::clone(&server);
                let sessions = Arc::clone(&sessions);
                async move { handle_request(req, &server, &sessions).await }
            });

            if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                eprintln!("HTTP connection error: {}", err);
            }
        });
    }
}

/// 主请求路由：根据 method + path 分发
async fn handle_request(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let path = req.uri().path();
    let method = req.method().clone();

    match (method, path) {
        (Method::GET, "/health") => Ok(health_response()),
        (Method::POST, "/mcp") => handle_mcp_post(req, server, sessions).await,
        (Method::GET, "/mcp") => handle_mcp_get_sse(req, sessions).await,
        (Method::DELETE, "/mcp") => handle_mcp_delete(req, sessions).await,
        _ => Ok(not_found_response()),
    }
}

/// GET /health — 健康检查
fn health_response() -> Response<Full<Bytes>> {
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

/// POST /mcp — 处理 MCP JSON-RPC 请求
///
/// 2025-11-25 Streamable HTTP:
///   - Accept: application/json → 同步 JSON 响应
///   - Accept: text/event-stream → SSE 流式响应
///   - 首次请求自动创建 session（返回 Mcp-Session-Id）
async fn handle_mcp_post(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // 先提取 headers（collect 会 move req）
    let accept = req
        .headers()
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let want_sse = accept.contains("text/event-stream");
    let session_id = extract_or_create_session(&req, sessions);

    // 再读取 body
    let body = match req.collect().await {
        Ok(collected) => collected.to_bytes(),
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
    let body_str = match std::str::from_utf8(&body) {
        Ok(s) => s,
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": "Invalid UTF-8" }
                }),
            ))
        }
    };

    // 处理请求（可能是单条或批量）
    let is_batch = body_str.trim_start().starts_with('[');

    if want_sse {
        // SSE 流式响应模式
        http_sse::build_sse_response(body_str, is_batch, server, &session_id)
    } else if is_batch {
        // 同步批量响应
        let responses = handle_batch(body_str, server);
        Ok(session_json_response(
            StatusCode::OK,
            &responses,
            &session_id,
        ))
    } else {
        // 同步单条响应
        let response = server.handle_raw(body_str);
        let val = serde_json::to_value(&response)
            .unwrap_or_else(|_| json!({"error": "response serialization failed"}));
        Ok(session_json_response(StatusCode::OK, &val, &session_id))
    }
}

/// GET /mcp — SSE 连接（服务端推送 notifications）
async fn handle_mcp_get_sse(
    req: Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // 验证 session 存在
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

    // 返回 SSE 心跳流（保持连接，后续可推送通知）
    Ok(sse_heartbeat_response())
}

/// DELETE /mcp — 关闭 session
async fn handle_mcp_delete(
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

/// 处理批量 JSON-RPC 请求
fn handle_batch(body_str: &str, server: &McpServer) -> serde_json::Value {
    let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
        Ok(arr) => arr,
        Err(e) => {
            return json!({
                "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
        }
    };

    let responses: Vec<serde_json::Value> = requests
        .iter()
        .map(|r| {
            serde_json::to_value(server.handle_raw(&r.to_string()))
                .unwrap_or_else(|_| json!({"error": "serialization failed"}))
        })
        .collect();

    serde_json::Value::Array(responses)
}

/// 从请求头提取 session_id，若不存在则创建新 session
fn extract_or_create_session(
    req: &Request<hyper::body::Incoming>,
    sessions: &SessionManager,
) -> String {
    if let Some(id) = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
    {
        if sessions.has(id) {
            return id.to_string();
        }
    }
    sessions.create()
}

/// SSE 心跳响应（text/event-stream）
fn sse_heartbeat_response() -> Response<Full<Bytes>> {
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

/// 404 响应
fn not_found_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({
            "error": "Not Found",
            "available_endpoints": ["/mcp", "/health"]
        }),
    )
}

/// JSON 响应（无 session）
fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "POST, GET, DELETE, OPTIONS")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, Accept, Mcp-Session-Id",
        )
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}

/// JSON 响应（带 Mcp-Session-Id header）
fn session_json_response(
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
            "Content-Type, Accept, Mcp-Session-Id",
        )
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}
