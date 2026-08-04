/// DSQP Streamable HTTP Transport — 2025-11-25 协议
///
/// 实现 DSQP Streamable HTTP 传输层（替代旧版 HTTP+SSE 双端点模式）：
///   POST /dsqp         → DSQP 请求（单条或批量）
///     - Accept: application/json → 同步 JSON 响应
///     - Accept: text/event-stream → SSE 流式响应
///   GET  /dsqp         → SSE 连接（服务端推送 notifications）
///   DELETE /dsqp       → 关闭 session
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
/// 用法：pks-db --server 127.0.0.1:3000
use crate::engine::PksDb;
use crate::protocol::rate_limiter::RateLimiter;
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

use super::admin;
use super::http_dsqp;
use super::http_helpers::{
    health_response, json_response, not_found_response, rate_limited_response,
    session_json_response, sse_heartbeat_response, unauthorized_response,
};
use super::http_mcp;
use super::http_security::{apply_cors_policy, check_auth};
use super::http_session::SessionManager;
#[cfg(feature = "sql-compat")]
use super::http_sql;
use super::http_sse;
use super::server::McpServer;
#[cfg(feature = "distributed")]
use crate::distributed::leader_redirect::is_write_operation;

/// 最大请求体大小（32MB）
const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// 最大批量请求数量
pub(super) const MAX_BATCH_COUNT: usize = 1000;

/// B39: 最大并发连接数（防止 Slowloris / 连接数 OOM）
const MAX_CONCURRENT_CONNECTIONS: usize = 1024;

/// 启动 MCP Streamable HTTP Server（阻塞运行）
///
/// 安全：通过 `PKS_SERVER_API_KEY` 环境变量配置 API Key 认证（铁律 20）。
/// 未设置时输出警告但仍可连接（便于开发环境调试）。
///
/// B39: 支持 Ctrl+C 优雅关闭 + Semaphore 限制最大并发连接数。
pub async fn serve_http(
    db: PksDb,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(McpServer::new(db));
    let sessions = Arc::new(SessionManager::new());
    let limiter = Arc::new(RateLimiter::with_defaults());

    // 铁律 20：从环境变量读取 API Key。非 loopback 监听默认必须认证。
    let api_key = std::env::var("PKS_SERVER_API_KEY").ok();
    let insecure_dev = std::env::var("PKS_SERVER_ALLOW_INSECURE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    // EPMC-001 修复：loopback 也强制要求 API Key。原逻辑仅非 loopback 必须认证，
    // loopback 开发服务器无 key 运行时，任意恶意网页可借 CORS * 跨域 POST 读写本地库。
    // 纯本机调试需免认证时显式设 PKS_SERVER_ALLOW_INSECURE=1。
    if api_key.is_none() && !insecure_dev {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "PKS_SERVER_API_KEY is required (even on loopback). Set PKS_SERVER_ALLOW_INSECURE=1 only for trusted local debugging.",
        )));
    }
    if api_key.is_some() {
        eprintln!("  Authentication: API Key enabled (PKS_SERVER_API_KEY)");
    } else {
        // 走到这里只可能是 insecure_dev（上方已拦截「无 key 且非 insecure」的启动）
        eprintln!("  WARNING: PKS_SERVER_ALLOW_INSECURE enabled — running WITHOUT authentication!");
    }
    let api_key = Arc::new(api_key);

    let listener = TcpListener::bind(addr).await?;

    eprintln!(
        "PKS-DB Unified Server (Streamable HTTP) listening on http://{}",
        addr
    );
    eprintln!("  POST /mcp     → AI Agent (MCP protocol)");
    eprintln!("  POST /dsqp    → Machine/Microservice (DSQP direct)");
    eprintln!("  POST /sql     → Human/BI Tool (SQL analysis)");
    eprintln!("  GET  /health  → Health check");
    #[cfg(feature = "sql-compat")]
    eprintln!("  POST /sql     → SQL compatibility (PostgreSQL/MySQL dialect)");

    // B39: Semaphore 限制最大并发连接数，防止无限 spawn 导致 OOM
    let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

    // Plan3 §7：启动迁移调度器后台循环（每 60s 检查 cron 规则）
    #[cfg(feature = "datafusion-integration")]
    {
        // 启动孤儿任务回收：把进程重启前残留的 Running 任务翻为 Paused，
        // 避免"永久 Running"僵尸态（执行它的 tokio::task 已随旧进程消失）。
        match crate::datafusion::recover_orphan_tasks(&server.db) {
            Ok(n) if n > 0 => {
                eprintln!("启动回收：{n} 个孤儿迁移任务（Running → Paused）")
            }
            Ok(_) => {}
            Err(e) => eprintln!("启动孤儿任务回收失败（不影响启动）: {e}"),
        }
        crate::datafusion::start_scheduler(std::sync::Arc::clone(&server.db));
    }

    // B39: 监听 Ctrl+C 优雅关闭信号
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);

    loop {
        // B39: select! 监听 accept 和 shutdown 信号
        tokio::select! {
            biased;
            _ = &mut shutdown => {
                eprintln!("DSQP HTTP Server: received shutdown signal, stopping...");
                break;
            }
            accept_result = listener.accept() => {
                let (stream, remote) = accept_result?;
                let io = TokioIo::new(stream);
                let server = Arc::clone(&server);
                let sessions = Arc::clone(&sessions);
                let api_key = Arc::clone(&api_key);
                let limiter = Arc::clone(&limiter);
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
                        let limiter = Arc::clone(&limiter);
                        let client_addr = remote.ip().to_string();
                        async move {
                            // 捕获请求 Origin 供 CORS 后处理（A1：白名单回显）
                            let origin = req
                                .headers()
                                .get("origin")
                                .and_then(|v| v.to_str().ok())
                                .map(|s| s.to_string());
                            let mut resp = handle_request(req, &server, &sessions, &api_key, &limiter, &client_addr).await?;
                            apply_cors_policy(&mut resp, origin.as_deref());
                            Ok::<Response<Full<Bytes>>, hyper::Error>(resp)
                        }
                    });

                    if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                        eprintln!("HTTP connection error: {}", err);
                    }
                });
            }
        }
    }

    eprintln!("DSQP HTTP Server: shutdown complete.");
    Ok(())
}

/// 主请求路由：根据 method + path 分发
pub async fn handle_request<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
    api_key: &Option<String>,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    {
    let path = req.uri().path();
    let method = req.method().clone();

    match (method, path) {
        (Method::GET, "/health") => Ok(health_response()),
        // 三足鼎立架构：/mcp给AI Agent，/dsqp给机器，/sql给人类
        (Method::OPTIONS, "/mcp") => Ok(json_response(StatusCode::NO_CONTENT, &json!({}))),
        (Method::POST, "/mcp") => {
            // AI Agent端点 - MCP协议专用
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            http_mcp::handle_mcp_post(req, server, sessions).await
        }
        (Method::OPTIONS, "/dsqp") => Ok(json_response(StatusCode::NO_CONTENT, &json!({}))),
        (Method::POST, "/dsqp") => {
            // 机器/微服务端点 - DSQP直通
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            http_dsqp::handle_dsqp_post(req, server, sessions).await
        }
        (Method::GET, "/mcp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            http_mcp::handle_mcp_get_sse(req, sessions).await
        }
        (Method::DELETE, "/mcp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            http_mcp::handle_mcp_delete(req, sessions).await
        }
        (Method::GET, "/dsqp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            http_dsqp::handle_dsqp_get_sse(req, sessions).await
        }
        (Method::DELETE, "/dsqp") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            http_dsqp::handle_dsqp_delete(req, sessions).await
        }
        // SQL 兼容插件端点（复用现有HTTP服务）
        #[cfg(feature = "sql-compat")]
        (Method::POST, "/sql") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            http_sql::handle_sql_post_internal(req, server).await
        }
        // DSQP 规范：SSE 推送订阅端点 /dsqp/events/:subscription_id
        (Method::GET, path) if path.starts_with("/dsqp/events/") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            http_dsqp::handle_sse_events(req, server).await
        }

        // ============================================
        // Admin API for Dashboard (/api/*)
        // 只暴露 DSQP 无法覆盖的聚合只读端点
        // ============================================
        (Method::GET, "/api/info") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::system::handle_info(server)
        }
        (Method::GET, "/api/health") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::system::handle_health(server)
        }
        (Method::GET, "/api/metrics") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::system::handle_metrics(server)
        }
        (Method::GET, "/api/config") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::config::handle_get_config(server)
        }
        (Method::PUT, "/api/config") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::config::handle_put_config(req, server).await
        }
        (Method::POST, "/api/config/reload") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::config::handle_reload_config(server)
        }
        // GPU 加速
        (Method::GET, "/api/gpu") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::gpu::handle_gpu_info()
        }
        (Method::PUT, "/api/gpu/thresholds") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::gpu::handle_set_thresholds(req).await
        }
        // 国密
        (Method::GET, "/api/crypto") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::crypto::handle_crypto_info()
        }
        (Method::POST, "/api/crypto/sm3") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::crypto::handle_sm3(req).await
        }
        (Method::POST, "/api/crypto/sm4") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::crypto::handle_sm4(req).await
        }
        (Method::POST, "/api/crypto/sm2") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::crypto::handle_sm2(req).await
        }
        (Method::GET, "/api/crypto/sm9") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::crypto::handle_sm9_info()
        }
        // ============================================
        // 集群 / TransQL
        (Method::GET, "/api/cluster") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::cluster::handle_cluster_info(server)
        }
        (Method::GET, "/api/transql") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::transql::handle_transql_info(server)
        }
        // ============================================
        // 数据导入（Phase 2-3，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/import/upload") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_upload(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/import/preview") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_preview(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/import/execute") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_execute(req, server).await
        }
        // 数据导出（Phase 2，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/export/table") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::export::handle_export_table(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/export/query") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::export::handle_export_query(req, server).await
        }
        // ============================================
        // 迁移后验证 API（Plan3 六，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/verify") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_verify(req, server).await
        }
        // 异步迁移执行（Plan3 五，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/execute") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_execute(req, server).await
        }
        // 迁移调度规则 API（Plan3 七，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/schedules") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::migration::handle_schedule_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/migration/schedules") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::migration::handle_schedule_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::DELETE, "/api/migration/schedules") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::migration::handle_schedule_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/migration/versions") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::migration::handle_versions_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/versions/rollback") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_version_rollback(req, server).await
        }
        // ============================================
        // 联邦查询 / 本地化 API（Phase 3，需 sql-compat feature）
        #[cfg(feature = "sql-compat")]
        (Method::POST, "/api/foreign/localize") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_localize(req, server).await
        }
        #[cfg(feature = "sql-compat")]
        (Method::POST, "/api/foreign/copy") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_copy(req, server).await
        }
        #[cfg(feature = "sql-compat")]
        (Method::POST, "/api/foreign/query") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_query(req, server).await
        }
        #[cfg(feature = "sql-compat")]
        (Method::GET, "/api/foreign/stats") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_foreign_stats(req, server).await
        }
        // 外部数据源注册/注销（Phase 3-4）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/foreign/register") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_register(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/foreign/unregister") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_unregister(req, server).await
        }
        // ============================================
        // 映射模板 API（Phase 2-5，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/mapping/templates/save") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_template_save(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/mapping/templates") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_template_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/mapping/templates/load") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_template_load(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::DELETE, "/api/mapping/templates/delete") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_template_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/mapping/templates/use") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_template_use(req, server).await
        }
        // 迁移任务管理（Plan3 五）
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/tasks/create") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/migration/tasks") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_task_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/migration/tasks/detail") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_task_detail(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::POST, "/api/migration/tasks/status") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_status(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::DELETE, "/api/migration/tasks/delete") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_task_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        (Method::GET, "/api/audit") => {
            if !check_auth(&req, api_key) {
                return Ok(unauthorized_response());
            }
            admin::import::handle_audit_list(req, server).await
        }
        // ============================================

        _ => Ok(not_found_response()),
    }
}

/// POST /dsqp — 处理 DSQP 请求
///
/// 2025-11-25 Streamable HTTP:
///   - Accept: application/json → 同步 JSON 响应
///   - Accept: text/event-stream → SSE 流式响应
///   - 首次请求自动创建 session（返回 Mcp-Session-Id）
async fn handle_dsqp_post(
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

    // 分布式 LeaderRedirect：Follower 收到写请求时返回 307 重定向到 Leader
    // 单节点模式 / Leader 节点 / 读请求 → check_leader_redirect 返回 None
    if let Some(redirect) = check_leader_redirect(server, body_str) {
        return Ok(redirect);
    }

    // 2PC RPC：内部跨节点事务控制（prepare/commit/rollback）
    // 在进入常规 DSQP 执行路径前拦截，避免递归 RPC + 操作级鉴权误拦截
    #[cfg(feature = "distributed")]
    if let Some(resp) = handle_2pc_rpc(server, body_str) {
        return Ok(json_response(StatusCode::OK, &resp));
    }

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

/// GET /dsqp — SSE 连接（服务端推送 notifications）
async fn handle_dsqp_get_sse(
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

/// DELETE /dsqp — 关闭 session
async fn handle_dsqp_delete(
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

    // JSON-RPC 2.0 规范：空 batch 数组应返回 Invalid Request 错误
    if requests.is_empty() {
        return json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": -32600, "message": "Invalid Request: batch array must not be empty" }
        });
    }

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
pub(super) fn extract_or_create_session<B>(
    req: &Request<B>,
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

// ─── 分布式 LeaderRedirect：Follower 收到写请求时重定向到 Leader ───────────
//
// 遵循 [plans/分布式.md Phase 1b §6](file:///f:/datachain/pks-db/plans/分布式.md)。
// LeaderRedirectGuard 已在 distributed 模块实现，这里将其接入 HTTP 请求处理路径：
// 1. 解析请求 body 中的 DSQP operation（兼容单条 / 批量 / MCP tools/call）
// 2. 若为写操作且当前节点是 Follower，返回 307 Temporary Redirect
// 3. 读操作不重定向（Follower 可在 Lease 有效期内本地读）

/// 检查写请求是否需要重定向到 Leader
///
/// 返回 `Some(Response)` 表示应重定向（307 + Location header）；
/// 返回 `None` 表示当前节点可处理此请求。
///
/// 单节点模式 / Leader 节点 / 读请求 → 返回 None。
#[cfg(feature = "distributed")]
pub(super) fn check_leader_redirect(
    server: &McpServer,
    body_str: &str,
) -> Option<Response<Full<Bytes>>> {
    let rt = server.db.distributed.as_ref()?;

    // Leader 或单节点模式：无需重定向
    if rt.is_leader() {
        return None;
    }

    // 提取 DSQP operation 判断写/读
    // 无法判断时保守视为写（避免 Follower 误执行写操作破坏一致性）
    let is_write = extract_dsqp_operation(body_str)
        .map(|op| is_write_operation(&op))
        .unwrap_or(true);

    let leader_addr = rt.redirect_guard.check_redirect(is_write)?;

    // 构造 307 Temporary Redirect 响应
    let location = format!("http://{}", leader_addr);
    let body = Bytes::from(format!(
        r#"{{"error":"not_leader","leader":"{}","message":"Write requests must be sent to the Leader node"}}"#,
        leader_addr
    ));
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header("Location", location)
        .header("Content-Type", "application/json")
        .body(Full::new(body))
        .ok()
}

#[cfg(not(feature = "distributed"))]
#[allow(dead_code)]
pub(super) fn check_leader_redirect(
    _server: &McpServer,
    _body_str: &str,
) -> Option<Response<Full<Bytes>>> {
    None
}

// ─── 2PC RPC：内部跨节点事务控制 ──────────────────────────────────────────────
//
// GrpcNodeClient 通过 DSQP JSON 将 2PC prepare/commit/rollback 转发到远程节点。
// 此处拦截 `_2pc_*` 内部操作，直接操作本地 StorageBackend 事务接口，
// 不走常规 DSQP 执行路径（避免递归 RPC + 操作级鉴权误拦截）。
//
// 请求格式（JSON）：
//   Prepare: {"operation": "_2pc_prepare", "txn_id": "...", "ops": [{"table": "...", "key": ..., "values_hex": "..."}]}
//   Commit:  {"operation": "_2pc_commit",  "txn_id": "..."}
//   Rollback:{"operation": "_2pc_rollback","txn_id": "..."}
//
// 响应格式：
//   Prepare: {"vote": "ack"} 或 {"vote": "nack"}
//   Commit/Rollback: {}（空对象表示成功）

#[cfg(feature = "distributed")]
fn handle_2pc_rpc(server: &McpServer, body_str: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = match serde_json::from_str(body_str) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let op = v.get("operation")?.as_str()?;
    // 通过 PksDb.storage() 拿到顶层 StorageBackend（分布式模式下即 RemoteShardBackend），
    // 它已委托 begin/commit/rollback 到本地 backend。
    let storage = server.db.storage();

    match op {
        "_2pc_prepare" => {
            let txn_id = v.get("txn_id")?.as_str()?.to_string();
            match storage.begin(&txn_id) {
                Ok(_) => Some(json!({"vote": "ack"})),
                Err(e) => {
                    tracing::warn!(txn_id = %txn_id, error = %e, "2PC prepare 失败");
                    Some(json!({"vote": "nack"}))
                }
            }
        }
        "_2pc_commit" => {
            let txn_id = v.get("txn_id")?.as_str()?.to_string();
            match storage.commit(&txn_id) {
                Ok(()) => Some(json!({})),
                Err(e) => Some(json!({"error": e.to_string()})),
            }
        }
        "_2pc_rollback" => {
            let txn_id = v.get("txn_id")?.as_str()?.to_string();
            match storage.rollback(&txn_id) {
                Ok(()) => Some(json!({})),
                Err(e) => Some(json!({"error": e.to_string()})),
            }
        }
        _ => None,
    }
}

#[cfg(not(feature = "distributed"))]
#[allow(dead_code)]
fn handle_2pc_rpc(_server: &McpServer, _body_str: &str) -> Option<serde_json::Value> {
    None
}

/// 从 DSQP / MCP 请求 body 提取 operation 字段
///
/// 兼容三种格式：
/// - DSQP 单条：`{ "operation": "insert", ... }`
/// - DSQP 批量：`[{ "operation": "insert" }, ...]`（取首条）
/// - MCP tools/call：`{ "method": "tools/call", "params": { "arguments": { "operation": "insert" } } }`
#[cfg(feature = "distributed")]
fn extract_dsqp_operation(body_str: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body_str).ok()?;

    // DSQP 单条
    if let Some(op) = v.get("operation").and_then(|o| o.as_str()) {
        return Some(op.to_string());
    }

    // MCP tools/call
    if v.get("method").and_then(|m| m.as_str()) == Some("tools/call") {
        if let Some(op) = v
            .pointer("/params/arguments/operation")
            .and_then(|o| o.as_str())
        {
            return Some(op.to_string());
        }
    }

    // DSQP 批量：取首条的 operation（批内若有写操作，整体按写处理）
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(op) = item.get("operation").and_then(|o| o.as_str()) {
                return Some(op.to_string());
            }
        }
    }

    None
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
        .body(Full::new(Bytes::from(body)))
        .unwrap())
}

/// 格式化 SSE 事件（辅助函数）
fn format_sse_event(event_type: &str, data: &str) -> String {
    format!("event: {}\ndata: {}\n\n", event_type, data)
}

