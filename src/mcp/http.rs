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
/// 安全限制：
///   - MAX_BODY_SIZE: 32MB（防止内存耗尽 DoS）
///   - MAX_BATCH_COUNT: 1000（防止批量请求耗尽线程池）
///
/// 用法：pks-db --mcp-http 127.0.0.1:3000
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

use super::http_helpers::{
    health_response, json_response, not_found_response, session_json_response,
    sse_heartbeat_response, unauthorized_response,
};
use super::http_session::SessionManager;
use super::http_sse;
use super::server::McpServer;

#[cfg(feature = "sql-compat")]
use crate::sql_compat::{SqlRequest, SqlResponse};

#[cfg(feature = "sql-compat")]
use crate::sql_compat::handler::handle_sql_post;

/// 最大请求体大小（32MB）
const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// 最大批量请求数量
pub(super) const MAX_BATCH_COUNT: usize = 1000;

/// B39: 最大并发连接数（防止 Slowloris / 连接数 OOM）
const MAX_CONCURRENT_CONNECTIONS: usize = 1024;

/// 启动 MCP Streamable HTTP Server（阻塞运行）
///
/// 安全：通过 `PKS_MCP_API_KEY` 环境变量配置 API Key 认证（铁律 20）。
/// 未设置时输出警告但仍可连接（便于开发环境调试）。
///
/// B39: 支持 Ctrl+C 优雅关闭 + Semaphore 限制最大并发连接数。
pub async fn serve_http(
    db: PksDb,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(McpServer::new(db));
    let sessions = Arc::new(SessionManager::new());

    // 铁律 20：从环境变量读取 API Key。非 loopback 监听默认必须认证。
    let api_key = std::env::var("PKS_MCP_API_KEY").ok();
    let insecure_dev = std::env::var("PKS_MCP_ALLOW_INSECURE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if api_key.is_none() && !addr.ip().is_loopback() && !insecure_dev {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "PKS_MCP_API_KEY is required when MCP HTTP listens on a non-loopback address",
        )));
    }
    if api_key.is_some() {
        eprintln!("  Authentication: API Key enabled (PKS_MCP_API_KEY)");
    } else if insecure_dev {
        eprintln!("  WARNING: PKS_MCP_ALLOW_INSECURE enabled — running without authentication!");
    } else {
        eprintln!("  Authentication: disabled for loopback-only development server");
    }
    let api_key = Arc::new(api_key);

    let listener = TcpListener::bind(addr).await?;

    eprintln!(
        "PKS-DB MCP Server (Streamable HTTP) listening on http://{}",
        addr
    );
    eprintln!("  POST /mcp     → JSON-RPC MCP requests (JSON/SSE)");
    eprintln!("  GET  /mcp     → SSE notification stream");
    eprintln!("  DELETE /mcp   → Close session");
    eprintln!("  GET  /health  → Health check");
    #[cfg(feature = "sql-compat")]
    eprintln!("  POST /sql     → SQL compatibility (PostgreSQL/MySQL dialect)");

    // B39: Semaphore 限制最大并发连接数，防止无限 spawn 导致 OOM
    let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

    // B39: 监听 Ctrl+C 优雅关闭信号
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);

    loop {
        // B39: select! 监听 accept 和 shutdown 信号
        tokio::select! {
            biased;
            _ = &mut shutdown => {
                eprintln!("MCP HTTP Server: received shutdown signal, stopping...");
                break;
            }
            accept_result = listener.accept() => {
                let (stream, _remote) = accept_result?;
                let io = TokioIo::new(stream);
                let server = Arc::clone(&server);
                let sessions = Arc::clone(&sessions);
                let api_key = Arc::clone(&api_key);
                let permit = Arc::clone(&semaphore);

                tokio::spawn(async move {
                    // B39: 获取 permit，超过 MAX_CONCURRENT_CONNECTIONS 则等待
                    let _permit = match permit.acquire_owned().await {
                        Ok(p) => p,
                        Err(_) => {
                            eprintln!("HTTP connection rejected: semaphore closed");
                            return;
                        }
                    };

                    let service = service_fn(move |req| {
                        let server = Arc::clone(&server);
                        let sessions = Arc::clone(&sessions);
                        let api_key = Arc::clone(&api_key);
                        async move { handle_request(req, &server, &sessions, &api_key).await }
                    });

                    if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                        eprintln!("HTTP connection error: {}", err);
                    }
                });
            }
        }
    }

    eprintln!("MCP HTTP Server: shutdown complete.");
    Ok(())
}

/// 检查 API Key 认证（常量时间比较，防止计时侧信道）
///
/// 返回 true 表示通过（或未启用认证），false 表示拒绝
fn check_auth(req: &Request<hyper::body::Incoming>, api_key: &Option<String>) -> bool {
    // 未配置 API Key 时允许通过（开发模式）
    let expected = match api_key {
        Some(k) => k.as_bytes(),
        None => return true,
    };

    // 提取 Authorization: Bearer <key>
    let auth_header = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    // 支持 "Bearer <key>" 格式
    let provided = if let Some(token) = auth_header.strip_prefix("Bearer ") {
        token.as_bytes()
    } else {
        // 也支持原始 key（无 Bearer 前缀，向后兼容）
        auth_header.as_bytes()
    };

    // 常量时间比较，防止计时侧信道攻击
    use subtle::ConstantTimeEq;
    provided.ct_eq(expected).into()
}

/// 主请求路由：根据 method + path 分发
async fn handle_request(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
    sessions: &SessionManager,
    api_key: &Option<String>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let path = req.uri().path();
    let method = req.method().clone();

    match (method, path) {
        (Method::GET, "/health") => Ok(health_response()),
        (Method::OPTIONS, "/mcp") => Ok(json_response(StatusCode::NO_CONTENT, &json!({}))),
        (Method::POST, "/mcp") => {
            // 认证检查（/health 不需要认证）
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            handle_mcp_post(req, server, sessions).await
        }
        (Method::GET, "/mcp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            handle_mcp_get_sse(req, sessions).await
        }
        (Method::DELETE, "/mcp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            handle_mcp_delete(req, sessions).await
        }
        // SQL 兼容插件端点（复用现有HTTP服务）
        #[cfg(feature = "sql-compat")]
        (Method::POST, "/sql") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            handle_sql_post_internal(req, server).await
        }
        // DSQP 规范：SSE 推送订阅端点 /dsqp/events/:subscription_id
        (Method::GET, path) if path.starts_with("/dsqp/events/") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            handle_sse_events(req, server).await
        }
        _ => Ok(not_found_response()),
    }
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

    // 检查 Content-Length 是否超过上限（防止内存耗尽）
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

    let session_id = extract_or_create_session(&req, sessions);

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
                        "error": { "code": -32700, "message": format!("Body too large: exceeds {} bytes", MAX_BODY_SIZE) }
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
pub(super) fn handle_batch(body_str: &str, server: &McpServer) -> serde_json::Value {
    let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
        Ok(arr) => arr,
        Err(e) => {
            return json!({
                "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
        }
    };

    // 检查批量请求数量上限
    if requests.len() > MAX_BATCH_COUNT {
        return json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": -32603, "message": format!("Batch too large: {} requests (max {})", requests.len(), MAX_BATCH_COUNT) }
        });
    }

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

/// GET /dsqp/events/:subscription_id — SSE 推送端点
///
/// DSQP 规范要求：watch 操作的 push 模式通过 SSE 推送事件。
/// 客户端通过 GET /dsqp/events/{subscription_id} 建立 SSE 连接，
/// 服务端持续推送该订阅的事件。
async fn handle_sse_events(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    // 从路径中提取 subscription_id（/dsqp/events/42）
    let path = req.uri().path();
    let subscription_id = match path.strip_prefix("/dsqp/events/") {
        Some(id_str) => match id_str.parse::<u64>() {
            Ok(id) => id,
            Err(_) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "error": "Invalid subscription ID",
                        "path": path
                    }),
                ));
            }
        },
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &json!({"error": "Invalid events path"}),
            ));
        }
    };

    // 获取待推送的事件（通过 executor 的 observers）
    let events = {
        // server.db 是 Arc<PksDb>，PksDb 有 pub(crate) executor: Arc<DsqpExecutor>
        // 需要通过 PksDb 访问 executor
        let exec = &server.db;
        // 由于 executor 是 pub(crate)，在 server 模块中可以访问
        exec.executor.observers.drain_push_events(subscription_id)
    };

    // 构建事件数据
    let event_data: Vec<String> = events
        .iter()
        .map(|e| {
            // 使用 ChangeEvent 的 to_value() 方法
            format_sse_event("message", &e.to_value().to_string())
        })
        .collect();

    // 如果没有事件，返回空 SSE heartbeat
    let body = if event_data.is_empty() {
        format_sse_event("heartbeat", "{}")
    } else {
        event_data.join("\n")
    };

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .header("Access-Control-Allow-Origin", "*")
        .body(Full::new(Bytes::from(body)))
        .unwrap())
}

/// 格式化 SSE 事件（辅助函数）
fn format_sse_event(event_type: &str, data: &str) -> String {
    format!("event: {}\ndata: {}\n\n", event_type, data)
}

/// POST /sql 内部处理函数
#[cfg(feature = "sql-compat")]
async fn handle_sql_post_internal(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    use http_body_util::BodyExt;

    // 读取请求体
    let whole_body = match req.collect().await {
        Ok(b) => b,
        Err(e) => {
            let error_resp = SqlResponse::error(format!("请求体读取失败: {}", e));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp).unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    };

    let body_bytes = whole_body.to_bytes();
    let sql_request = match serde_json::from_slice::<SqlRequest>(&body_bytes) {
        Ok(req) => req,
        Err(e) => {
            let error_resp = SqlResponse::error(format!("JSON 解析失败: {}", e));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp).unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    };

    // 执行 SQL 查询
    let response = handle_sql_post(sql_request, &server.db).await;

    Ok(json_response(
        StatusCode::OK,
        &serde_json::to_value(&response).unwrap_or_else(|_| json!({"error": "响应序列化失败"})),
    ))
}
