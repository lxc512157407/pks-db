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
// Dashboard 静态资源服务（plan26 0.1）
use super::http_static;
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
    health_response, json_response, k8s_healthz_response, k8s_readyz_response,
    not_found_response, prometheus_metrics_response,
    rate_limited_response, sse_heartbeat_response, unauthorized_response,
};
use super::http_security::{apply_cors_policy, check_auth};
use super::http_session::SessionManager;
#[cfg(feature = "sql-compat")]
use super::http_sql;
use super::server::McpServer;
use crate::auth::session::SessionStore;
#[cfg(feature = "distributed")]
use crate::distributed::leader_redirect::is_write_operation;

/// 最大请求体大小（32MB）——实装拷贝在 `http_dsqp` / `http_sql`（模块拆分后各自私有常量）；
/// 本常量为拆分遗留锚点，保留模块级文档语义。
#[allow(dead_code)]
const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// 最大批量请求数量
pub const MAX_BATCH_COUNT: usize = 1000;

/// B39: 最大并发连接数（防止 Slowloris / 连接数 OOM）
const MAX_CONCURRENT_CONNECTIONS: usize = 1024;

/// SM9 用户认证器句柄类型。
///
/// crypto-gm 启用 = `Option<Arc<Sm9Authenticator>>`；关闭 = `Option<()>`（恒 None，
/// SM9 认证路径整体不编译，请求全部走 API Key）。两种情况下 None 语义一致。
#[cfg(feature = "crypto-gm")]
pub(super) type Sm9AuthRef = Option<Arc<crate::auth::Sm9Authenticator>>;
#[cfg(not(feature = "crypto-gm"))]
pub(super) type Sm9AuthRef = Option<()>;

// ── 访问记录辅助 ──────────────────────────────────────────────────────────────

/// 从 HTTP 请求提取尝试访问的主体 ID（用于访问记录，认证前）。
///
/// 返回规则：
/// - SM9 Authorization 头含 `id=` → 提取该 identity（未验签，仅用于追溯）
/// - 其他 Authorization 头 → "api_key_user"
/// - 无 Authorization 头 → "anonymous"
pub(crate) fn extract_agent_id<B>(req: &Request<B>) -> String {
    if let Some(auth_header) = req.headers().get("authorization")
        && let Ok(s) = auth_header.to_str()
    {
        if let Some(rest) = s.strip_prefix("SM9 ")
            && let Some(id) = rest.strip_prefix("id=")
        {
            return id.to_string();
        }
        return "api_key_user".to_string();
    }
    "anonymous".to_string()
}

/// 记录访问日志（fail-open，不阻断主流程）。
pub(crate) fn record_access_log(
    audit_manager: &crate::protocol::audit_log::AuditLogManager,
    method: &Method,
    path: &str,
    agent_id: &str,
    result: &str,
    client_addr: &str,
) {
    let _ = audit_manager.record_access(
        method.as_str(),
        path,
        agent_id,
        result,
        None, // trace_id 在 DSQP 层记录，HTTP 层暂无统一 header
        Some(client_addr),
    );
}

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
    // plan26 3.4：[rate_limit] 段基线（fill_defaults 后总能取到）
    let rate_cfg = db.config().as_ref().rate_limit.clone();
    // F59：[tls] 段在 db move 进 server 前读取
    #[cfg(feature = "tls")]
    let tls_cfg = db.config().as_ref().tls.clone();
    let server = Arc::new(McpServer::new(db));
    let sessions = Arc::new(SessionManager::new());
    // plan26 3.4：limiter 构建改走 [rate_limit] 段（默认与旧 with_defaults 一致），
    // 并注册进进程级 GLOBAL_LIMITER 供 GET/PUT /api/limits 热调。
    let limiter = Arc::new(RateLimiter::new(
        crate::protocol::rate_limiter::RateLimitConfig {
            window_secs: rate_cfg.window_secs,
            max_requests: rate_cfg.max_requests,
            max_clients: std::num::NonZeroUsize::new(rate_cfg.max_clients.max(1))
                .expect("max_clients clamped to >= 1"),
            cleanup_interval_secs: rate_cfg.cleanup_interval_secs,
        },
    ));
    admin::limits::set_global_limiter(Arc::clone(&limiter));
    // Plan 23：auth 会话存储（HTTP 边界认证 + task-local Principal 传递）
    // 用 SessionPolicy 带上新鲜度门（三级失效：Read 宽松 / Write 30min / Schema 10min）。
    let auth_sessions = Arc::new(SessionStore::with_policy(
        crate::auth::session::DEFAULT_SESSION_TTL_SECS,
        crate::auth::session::DEFAULT_MAX_SESSIONS_PER_PRINCIPAL,
        crate::auth::session::SessionPolicy::default(),
    ));
    // plan26 3.7：注册进进程级 GLOBAL_SESSIONS 供 GET/DELETE /api/sessions 管理。
    admin::sessions::set_global_sessions(Arc::clone(&auth_sessions));

    // SM9 用户认证信任锚：从 PKS_SM9_MASTER_PUBLIC（hex 未压缩 master_public，258 hex=129 字节）加载。
    // 未配置 → None，SM9 请求直接 401（回退 API Key）。Arc 单例保证 ReplayWindow 跨请求生效。
    //
    // crypto-gm 关闭时 Sm9Authenticator 不编译，sm9_auth 恒为 None（SM9 认证整体不可用）。
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<Arc<crate::auth::Sm9Authenticator>> =
        match std::env::var("PKS_SM9_MASTER_PUBLIC") {
            Ok(hex) => match crate::auth::Sm9Authenticator::from_master_public_hex(&hex) {
                Ok(a) => {
                    eprintln!("  Authentication: SM9 user auth enabled (PKS_SM9_MASTER_PUBLIC)");
                    Some(Arc::new(a))
                }
                Err(e) => {
                    eprintln!("  WARNING: PKS_SM9_MASTER_PUBLIC 解析失败，SM9 认证不可用: {e}");
                    None
                }
            },
            Err(_) => {
                eprintln!(
                    "  Authentication: SM9 not configured (set PKS_SM9_MASTER_PUBLIC to enable)"
                );
                None
            }
        };
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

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

    // F59：进程内 TLS 终止（[tls] enabled=true 且编译进 tls feature 时生效）。
    // 两种满足 spec §10.3.9 的方式之一；未启用时明文 + API Key（部署层反代
    // 终止是另一条路）。证书构建期加载（路径为空=配置错误，fail-fast）。
    #[cfg(feature = "tls")]
    let tls_acceptor: Option<tokio_rustls::TlsAcceptor> = {
        if tls_cfg.enabled {
            use std::sync::Arc as StdArc;
            let certs = crate::http_tls::load_certs(&tls_cfg.cert_path)?;
            let key = crate::http_tls::load_key(&tls_cfg.key_path)?;
            // [security].tls_min_version 接线（2026-09-05）：配置默认 "1.3"
            // 现真实生效——TLS 1.2 客户端将被默认拒绝（此前 rustls 默认放行
            // 1.2，配置口径比现实严）；"1.2" = [1.2,1.3]；空串 = rustls 默认。
            let min_version = tls_cfg.tls_min_version.trim();
            let protocol_versions: Vec<
                &'static tokio_rustls::rustls::SupportedProtocolVersion,
            > = match min_version {
                "" | "1.2" => vec![
                    &tokio_rustls::rustls::version::TLS12,
                    &tokio_rustls::rustls::version::TLS13,
                ],
                "1.3" => vec![&tokio_rustls::rustls::version::TLS13],
                other => {
                    return Err(format!(
                        "invalid security.tls_min_version {other:?}: 支持 1.2 / 1.3 / 空串(默认)"
                    )
                    .into());
                }
            };
            let config = tokio_rustls::rustls::ServerConfig::builder_with_protocol_versions(
                &protocol_versions,
            )
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("TLS 私钥与证书不匹配: {e}"))?;
            eprintln!("  TLS: enabled (cert: {})", tls_cfg.cert_path);
            Some(tokio_rustls::TlsAcceptor::from(StdArc::new(config)))
        } else {
            None
        }
    };

    let listener = TcpListener::bind(addr).await?;

    // Plan 24 Wave A：rmcp 3.x 引擎端点（/mcp）。2026-08-21 提前收割后旧自研
    // JSON-RPC 引擎已物理删除，/mcp 为 rmcp 唯一实现（无双轨）。鉴权/限流/
    // 访问记录与主路由同规则；
    // 身份随请求接线（API Key ≡ super_admin / SM9 验签 principal）。
    // 会话管理器跨请求共享（Mcp-Session-Id 复用），service 按请求构造（身份可变；
    // StreamableHttpService 全部共享态都在 Arc<M>，Clone 廉价，无需全局锁）。
    #[cfg(feature = "mcp-sdk")]
    let rmcp_sessions = crate::mcp::server::rmcp_engine::shared_session_manager();

    eprintln!(
        "PKS-DB Unified Server (Streamable HTTP) listening on http://{}",
        addr
    );
    eprintln!("  POST /mcp     → AI Agent (MCP protocol)");
    #[cfg(not(feature = "mcp-sdk"))]
    eprintln!("    (警告: 未开启 mcp-sdk feature，/mcp 返回 410 Gone)");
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

    // Phase 3a: K8s 优雅退出信号（SIGTERM + Ctrl+C，跨平台）
    // Unix: 同时监听 SIGTERM（K8s 默认）和 SIGINT（Ctrl+C）
    // 非 Unix: 仅 Ctrl+C
    let shutdown = async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            // 尝试安装 SIGTERM 处理器；失败则回退到仅 Ctrl+C
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = sigterm.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
                return;
            }
            tracing::warn!("Phase 3a: 无法监听 SIGTERM，回退到 Ctrl+C");
        }
        // Non-Unix 或 SIGTERM 安装失败：仅 Ctrl+C
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(shutdown);

    loop {
        // B39 / Phase 3a: select! 监听 accept 和 shutdown 信号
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
                let auth_sessions = Arc::clone(&auth_sessions);
                let sm9_auth = sm9_auth.clone();
                #[cfg(feature = "mcp-sdk")]
                let rmcp_sessions = Arc::clone(&rmcp_sessions);
                #[cfg(feature = "tls")]
                let tls_acceptor = tls_acceptor.clone();

                tokio::spawn(async move {
                    // B39: 获取 permit，超过 MAX_CONCURRENT_CONNECTIONS 则等待
                    let _permit = match permit.acquire_owned().await {
                        Ok(p) => p,
                        Err(_) => {
                            eprintln!("HTTP connection rejected: semaphore closed");
                            return;
                        }
                    };

                    // F59：TLS 握手（acceptor 存在时包一层；HTTP 逻辑零改动）。
                    // 明文/TLS 流装箱统一：dyn 双主 trait 不合法，组合 trait 模式
                    /// 明文/TLS 连接流的统一装箱目标（hyper serve 官方模式）
                    #[cfg(feature = "tls")]
                    trait ConnStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
                    #[cfg(feature = "tls")]
                    impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> ConnStream
                        for T
                    {
                    }
                    #[cfg(feature = "tls")]
                    let io: TokioIo<Box<dyn ConnStream>> =
                        if let Some(acceptor) = tls_acceptor.as_ref() {
                            match acceptor.accept(io.into_inner()).await {
                                Ok(tls_stream) => TokioIo::new(Box::new(tls_stream) as Box<dyn ConnStream>),
                                Err(e) => {
                                    eprintln!("TLS handshake failed from {remote}: {e}");
                                    return;
                                }
                            }
                        } else {
                            TokioIo::new(Box::new(io.into_inner()) as Box<dyn ConnStream>)
                        };
                    #[cfg(not(feature = "tls"))]
                    let io = io;

                    let service = service_fn(move |req| {
                        let server = Arc::clone(&server);
                        let sessions = Arc::clone(&sessions);
                        let api_key = Arc::clone(&api_key);
                        let limiter = Arc::clone(&limiter);
                        let auth_sessions = Arc::clone(&auth_sessions);
                        let sm9_auth = sm9_auth.clone();
                        #[cfg(feature = "mcp-sdk")]
                        let rmcp_sessions = Arc::clone(&rmcp_sessions);
                        let client_addr = remote.ip().to_string();
                        async move {
                            // 捕获请求 Origin 供 CORS 后处理（A1：白名单回显）
                            let origin = req
                                .headers()
                                .get("origin")
                                .and_then(|v| v.to_str().ok())
                                .map(|s| s.to_string());

                            // 🎯 #9 SSE 进度推送旁路：流式 body（BoxBody）无法走 handle_request
                            // 的 Full<Bytes> 返回类型，在此提前分流。datafusion-integration 门控。
                            #[cfg(feature = "datafusion-integration")]
                            {
                                let path = req.uri().path();
                                let method = req.method().clone();
                                if method == hyper::Method::GET
                                    && path == "/api/migration/tasks/progress"
                                {
                                    // F3：SSE 旁路此前完全不产生访问记录，补齐（凡到即记）
                                    let agent_id = extract_agent_id(&req);
                                    let path = path.to_string();
                                    if !check_auth(&req, &api_key) {
                                        record_access_log(
                                            &server.db.executor.audit_manager,
                                            &method,
                                            &path,
                                            &agent_id,
                                            "auth_failed",
                                            &client_addr,
                                        );
                                        let mut resp = unauthorized_response();
                                        apply_cors_policy(&mut resp, origin.as_deref());
                                        let boxed: Response<http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>> =
                                            resp.map(|b| b.map_err(|e| match e {}).boxed());
                                        return Ok::<_, hyper::Error>(boxed);
                                    }
                                    let mut sse_resp =
                                        admin::import::handle_task_progress_sse(req, &server)
                                            .await?;
                                    record_access_log(
                                        &server.db.executor.audit_manager,
                                        &method,
                                        &path,
                                        &agent_id,
                                        "success",
                                        &client_addr,
                                    );
                                    // CORS header（复用逻辑，但流式 body 不走 apply_cors_policy 因签名吃 Full）
                                    sse_resp.headers_mut().insert(
                                        hyper::header::ACCESS_CONTROL_ALLOW_ORIGIN,
                                        hyper::header::HeaderValue::from_static("*"),
                                    );
                                    return Ok(sse_resp);
                                }
                            }

                            // 🎯 Plan 24 Wave A：rmcp 3.x 引擎分流（/mcp）。
                            // 响应是 rmcp 的 BoxBody（SSE 流式），Full<Bytes> 装不下，
                            // 故在 handle_request 之前分流（同 SSE 旁路模式）。
                            // 身份接线：SM9 scheme → authenticate 验签（含会话复用，
                            // dispatch_sm9 同款链路）；API Key → super_admin（principal.rs
                            // 既有等价：全局 PKS_SERVER_API_KEY 持有者 ≡ 超管）。
                            // service 按请求构造（身份随请求），会话管理器跨请求共享。
                            // 两条认证分支的 req 统一重组为 Request<Full<Bytes>>
                            // （SM9 验签必须读 body；API Key 顺势对齐类型，单一调用路径）。
                            #[cfg(feature = "mcp-sdk")]
                            if req.uri().path() == "/mcp" {
                                use crate::mcp::server::rmcp_engine::serve_rmcp_request;
                                let method = req.method().clone();
                                let agent_id = extract_agent_id(&req);
                                let path = "/mcp".to_string();
                                let path = path.as_str();

                                // ── 认证 ──（classify 先行不 move req；crypto-gm 关闭时
                                //    classify_auth 永不返回 Sm9，SM9 分支整体不编译）
                                #[cfg(feature = "crypto-gm")]
                                let is_sm9 = matches!(
                                    super::http_security::classify_auth(&req),
                                    super::http_security::AuthMethod::Sm9
                                );
                                #[cfg(not(feature = "crypto-gm"))]
                                let is_sm9 = false;

                                let auth_result: Result<
                                    (crate::auth::Principal, Option<crate::auth::principal_context::AuthSnapshot>, hyper::Request<Full<Bytes>>, Option<String>, bool),
                                    hyper::Response<Full<Bytes>>,
                                > = if is_sm9 {
                                    #[cfg(feature = "crypto-gm")]
                                    {
                                        match super::sm9_auth_middleware::authenticate(
                                            req,
                                            &sm9_auth,
                                            &auth_sessions,
                                        )
                                        .await
                                        {
                                            Ok(super::sm9_auth_middleware::Sm9AuthOutcome::Authenticated {
                                                principal,
                                                session_id,
                                                session_new,
                                                last_auth,
                                                policy,
                                                req,
                                            }) => Ok((
                                                principal,
                                                Some(crate::auth::principal_context::AuthSnapshot {
                                                    session_id: session_id.clone(),
                                                    last_auth,
                                                    policy,
                                                }),
                                                req,
                                                Some(session_id),
                                                session_new,
                                            )),
                                            // classify 已判 Sm9，Passthrough 理论不可达；防御性拒绝
                                            Ok(_) => Err(unauthorized_response()),
                                            // 验签/会话失败：authenticate 已备好 401 响应
                                            Err(resp) => Err(resp),
                                        }
                                    }
                                    #[cfg(not(feature = "crypto-gm"))]
                                    unreachable!("is_sm9 在 crypto-gm 关闭时恒为 false")
                                } else {
                                    if !check_auth(&req, &api_key) {
                                        Err(unauthorized_response())
                                    } else {
                                        // plan31 2.1：会话 / per-user Key / 全局 Key
                                        // 三源统一解析（API Key ≡ super_admin 语义
                                        // 保留在链内；per-user Key 得受限 Principal）。
                                        // 读 body 重组为 Full<Bytes>（与 SM9 分支类型对齐）。
                                        let (principal, _) =
                                            super::http_security::resolve_principal(&req);
                                        let (parts, body) = req.into_parts();
                                        match http_body_util::BodyExt::collect(body).await {
                                            Ok(collected) => Ok((
                                                principal.unwrap_or_else(|| {
                                                    crate::auth::Principal::super_admin(
                                                        "api-key-holder",
                                                    )
                                                }),
                                                None,
                                                hyper::Request::from_parts(
                                                    parts,
                                                    Full::new(collected.to_bytes()),
                                                ),
                                                None,
                                                false,
                                            )),
                                            Err(_) => Err(unauthorized_response()),
                                        }
                                    }
                                };

                                let (principal, auth_snapshot, resp_req, session_id, session_new) =
                                    match auth_result {
                                        Ok(t) => t,
                                        Err(mut resp) => {
                                            record_access_log(
                                                &server.db.executor.audit_manager,
                                                &method,
                                                path,
                                                &agent_id,
                                                "auth_failed",
                                                &client_addr,
                                            );
                                            apply_cors_policy(&mut resp, origin.as_deref());
                                            let boxed: Response<
                                                http_body_util::combinators::BoxBody<
                                                    Bytes,
                                                    std::convert::Infallible,
                                                >,
                                            > = resp.map(|b| b.map_err(|e| match e {}).boxed());
                                            return Ok::<_, hyper::Error>(boxed);
                                        }
                                    };

                                // ── 限流（与 /mcp 同规则）──
                                if !limiter.check(&client_addr) {
                                    record_access_log(
                                        &server.db.executor.audit_manager,
                                        &method,
                                        path,
                                        &agent_id,
                                        "rate_limited",
                                        &client_addr,
                                    );
                                    let mut resp = rate_limited_response();
                                    apply_cors_policy(&mut resp, origin.as_deref());
                                    let boxed: Response<
                                        http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>,
                                    > = resp.map(|b| b.map_err(|e| match e {}).boxed());
                                    return Ok::<_, hyper::Error>(boxed);
                                }

                                // ── 协议服务（service 按请求构造，身份随请求）──
                                let mut resp = serve_rmcp_request(
                                    resp_req,
                                    Arc::clone(&server),
                                    Arc::clone(&rmcp_sessions),
                                    principal,
                                    auth_snapshot,
                                )
                                .await;

                                // SM9 会话响应头（客户端复用会话；dispatch_sm9 同款语义）。
                                // HEADER_SESSION_ID 常量随 crypto-gm 门控；session_id 仅
                                // SM9 路径非 None，feature 关闭时恒为 None，跳过语义等价。
                                #[cfg(feature = "crypto-gm")]
                                if let Some(sid) = session_id
                                    && let Ok(val) = hyper::header::HeaderValue::from_str(&sid)
                                {
                                    resp.headers_mut().insert(
                                        crate::auth::sm9_auth::HEADER_SESSION_ID,
                                        val,
                                    );
                                }
                                // crypto-gm 关闭时 session_id 恒 None 且常量不编译，
                                // 显式消费避免 unused_variables
                                #[cfg(not(feature = "crypto-gm"))]
                                let _ = session_id;
                                if session_new {
                                    resp.headers_mut().insert(
                                        "x-pks-session-new",
                                        hyper::header::HeaderValue::from_static("1"),
                                    );
                                }
                                // BoxBody 响应走 HeaderMap 形态 CORS（策略与 /mcp 同源）
                                super::http_security::apply_cors_headers(
                                    resp.headers_mut(),
                                    origin.as_deref(),
                                );
                                record_access_log(
                                    &server.db.executor.audit_manager,
                                    &method,
                                    path,
                                    &agent_id,
                                    "success",
                                    &client_addr,
                                );
                                return Ok::<_, hyper::Error>(resp);
                            }

                            let mut resp = handle_request(req, &server, &sessions, &api_key, &limiter, &client_addr, &auth_sessions, &sm9_auth).await?;
                            apply_cors_policy(&mut resp, origin.as_deref());
                            // 统一转 BoxBody 以容纳 SSE 旁路的流式 body 类型
                            let boxed: Response<http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>> =
                                resp.map(|b| b.map_err(|e| match e {}).boxed());
                            Ok::<_, hyper::Error>(boxed)
                        }
                    });

                    // CR-2026-09-06-B1：Slowloris 防护——header_read_timeout 给请求头
                    // 解析加硬上限（默认无超时，慢客户端逐字节发头可永久占住连接）。
                    // 30s 对正常请求足够宽（头部通常 < 1s），对慢速攻击足够紧。
                    //
                    // CR-2026-09-08-P10 修复：B1 引入 header_read_timeout 时未配
                    // timer——hyper 语义是"Configured timeout + Time::Empty = panic"
                    //（hyper-1.11 src/common/time.rs check()），导致自 B1 起**每个**
                    // HTTP/1 连接 worker panic 断开（C/S 形态整体不可用；既有测试
                    // 直调 handler 未走真 socket，未暴露）。补 TokioTimer。
                    if let Err(err) = http1::Builder::new()
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(std::time::Duration::from_secs(30))
                        .keep_alive(true)
                        .serve_connection(io, service)
                        .await
                    {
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
///
/// SM9 认证分流：带 `Authorization: SM9 ...` 头的 POST 请求走中间件（读 body →
/// 验签 → issue/get 会话 → scope_principal 包裹下游 handler）；其余走原 check_auth。
/// 非 SM9 路径（API Key）100% 保留，未配 PKS_SM9_MASTER_PUBLIC 时完全回退现状。
/// 复杂度来自 HTTP 方法 × 路径的多分支路由，属入口热路径。
#[allow(clippy::cognitive_complexity, clippy::too_many_arguments)] // 路由入口的完整依赖面
pub async fn handle_request<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
    api_key: &Option<String>,
    limiter: &RateLimiter,
    client_addr: &str,
    auth_sessions: &crate::auth::session::SessionStore,
    sm9_auth: &Sm9AuthRef,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    let path = req.uri().path();
    let method = req.method().clone();

    // ── SM9 认证分流（仅对 SM9 scheme 的 POST 请求走独立路径） ──────────────
    // 设计：SM9 签名覆盖 body，须读完 body 后验签，故 SM9 请求整体交给中间件处理。
    // 这样 API Key/None 路径的 req 完全不被触碰，原 match 原样保留（非破坏）。
    if method == Method::POST
        && matches!(
            super::http_security::classify_auth(&req),
            super::http_security::AuthMethod::Sm9
        )
    {
        // SM9 路径：访问记录（②凡到即记）在 dispatch_sm9 内部经统一钩子 registry 触发，
        // 覆盖认证前的 attempt + 各失败/成功分支（钩子实现 = AccessLogHook）。
        // crypto-gm 关闭时 classify_auth 永不返回 Sm9，此分支不可达，故整体 cfg 掉。
        #[cfg(feature = "crypto-gm")]
        {
            return super::sm9_auth_middleware::dispatch_sm9(
                req,
                server,
                sessions,
                api_key,
                limiter,
                client_addr,
                auth_sessions,
                sm9_auth,
            )
            .await;
        }
        // crypto-gm 关闭：classify_auth 不会返回 Sm9，这里理论上不可达。
        #[cfg(not(feature = "crypto-gm"))]
        {
            return Ok(unauthorized_response());
        }
    }

    // ① 访问记录（非 SM9 路径）：认证前记录所有到达请求（含后续可能的认证失败/权限拒绝）
    let agent_id = extract_agent_id(&req);
    record_access_log(
        &server.db.executor.audit_manager,
        &method,
        path,
        &agent_id,
        "attempt",
        client_addr,
    );

    match (method.as_str(), path) {
        ("GET", "/health") => Ok(health_response()),
        ("GET", "/healthz") => Ok(k8s_healthz_response()),
        ("GET", "/readyz") => Ok(k8s_readyz_response(server)),
        // plan50 WP3：Prometheus 抓取端点。鉴权与协议端点同门（Bearer API key，
        // 监控侧 scrape_config 配置同 key）——指标含集群拓扑信息，不匿名暴露。
        ("GET", "/metrics") => {
            if !check_auth(&req, api_key) {
                record_access_log(
                    &server.db.executor.audit_manager,
                    &method,
                    path,
                    &agent_id,
                    "auth_failed",
                    client_addr,
                );
                return Ok(unauthorized_response());
            }
            Ok(prometheus_metrics_response(server))
        }
        // 三足鼎立架构：/mcp给AI Agent，/dsqp给机器，/sql给人类
        ("OPTIONS", "/mcp" | "/dsqp") => Ok(json_response(StatusCode::NO_CONTENT, &json!({}))),
        // 协议端点（/mcp、/dsqp、/sql、/dsqp/events/*）：鉴权+限流逻辑统一提取到下方辅助。
        ("POST" | "GET" | "DELETE", "/mcp" | "/dsqp") => {
            route_protocol_endpoints(
                req,
                server,
                sessions,
                api_key,
                limiter,
                client_addr,
                &agent_id,
            )
            .await
        }
        #[cfg(feature = "sql-compat")]
        ("POST", "/sql") => {
            route_protocol_endpoints(
                req,
                server,
                sessions,
                api_key,
                limiter,
                client_addr,
                &agent_id,
            )
            .await
        }
        // DSQP 规范：SSE 推送订阅端点 /dsqp/events/:subscription_id
        ("GET", ep) if ep.starts_with("/dsqp/events/") => {
            if !check_auth(&req, api_key) {
                record_access_log(
                    &server.db.executor.audit_manager,
                    &method,
                    ep,
                    &agent_id,
                    "auth_failed",
                    client_addr,
                );
                return Ok(unauthorized_response());
            }
            // ep 借用 req，handler 会 move req——先转 owned 供事后记录使用
            let ep = ep.to_string();
            let resp = http_dsqp::handle_sse_events(req, server).await?;
            record_access_log(
                &server.db.executor.audit_manager,
                &method,
                &ep,
                &agent_id,
                "success",
                client_addr,
            );
            Ok(resp)
        }
        // ============================================
        // Admin API for Dashboard (/api/*)
        // 只暴露 DSQP 无法覆盖的聚合只读端点
        // ============================================
        ("GET", "/metrics") => {
            // Prometheus 原生抓取端口（免 auth，K8s scraper 直接访问）
            admin::system::handle_metrics(server)
        }
        ("GET" | "POST" | "PUT" | "DELETE", path) if path.starts_with("/api/") => {
            route_admin_api(req, server, api_key, limiter, client_addr).await
        }
        // ============================================
        // Dashboard 静态资源（plan26 0.1：嵌入形态，免 auth——登录页需可达）
        // http_static 模块由 http-server feature 编入（mod.rs 同门控）
        // ============================================
        #[cfg(feature = "http-server")]
        ("GET", "/") => Ok(http_static::serve_index()),
        #[cfg(feature = "http-server")]
        ("GET", "/index.html") => Ok(http_static::serve_index()),
        #[cfg(feature = "http-server")]
        ("GET", "/favicon.svg") | ("GET", "/icons.svg") => Ok(http_static::serve_asset(path)),
        #[cfg(feature = "http-server")]
        ("GET", path) if path.starts_with("/assets/") => Ok(http_static::serve_asset(path)),
        // Monaco 编辑器运行时（dashboard/public/vs → dist/vs，嵌入清单同源提供）。
        // 不挂此分支会落进 SPA fallback 回 index.html——loader 拿到 HTML 当 JS
        // 解析失败，编辑器区挂 Loading 且连带 rpc 模式交互失效（plan31 1.4）。
        #[cfg(feature = "http-server")]
        ("GET", path) if path.starts_with("/vs/") => Ok(http_static::serve_asset(path)),
        // SPA 深链 fallback：非 API/协议前缀的 GET 一律回 index.html（前端路由接管）
        #[cfg(feature = "http-server")]
        ("GET", path) if is_spa_route(path) => Ok(http_static::serve_index()),

        _ => Ok(not_found_response()),
    }
}

/// SPA 路由判定：排除 API/协议/指标端点后的 GET 路径交给前端路由。
/// 未知 /api/* 不在此列（上方 /api/ 分支已捕获并由 admin 路由返 404 JSON）。
#[cfg(feature = "http-server")]
fn is_spa_route(path: &str) -> bool {
    !path.starts_with("/api/")
        && !matches!(
            path,
            "/metrics" | "/health" | "/healthz" | "/mcp" | "/dsqp" | "/sql"
        )
}

/// 协议端点路由（/mcp、/dsqp、/sql）。
///
/// 从 [`handle_request`] 提取：这些端点共享 auth（含访问记录）+ 部分需 rate-limit 的模式，
/// 单独成函数以控制主路由的认知复杂度。鉴权失败记录 auth_failed 并返回 401。
/// `method`/`path` 由 `req` 在函数内重新派生（避免借用在跨 await 点存活）。
#[allow(clippy::too_many_arguments)]
async fn route_protocol_endpoints<B>(
    req: Request<B>,
    server: &McpServer,
    sessions: &SessionManager,
    api_key: &Option<String>,
    limiter: &RateLimiter,
    client_addr: &str,
    agent_id: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // 统一鉴权：失败记 auth_failed 并 401；通过时不记（success 延迟到限流+路由完成后，
    // 否则限流 429/执行失败会被先记的 success 掩盖——F3 修复）。
    // plan31 2.1：门扩展为全局 Key **或** per-user API Key（受限用户可经 /dsqp、
    // /sql 走 RBAC；身份解析在 resolve_principal，不在门里）。
    let method = req.method().clone();
    // path 先转 owned：match 分支里 handler 会 move req，借用的 path 跨 move 存活
    // 会触发 E0505（route 失败的兜底记录仍需要 path）。
    let path = req.uri().path().to_string();
    let path = path.as_str();
    if let Some(resp) =
        auth_check_or_unauthorized(&req, api_key, server, &method, path, agent_id, client_addr)
    {
        return Ok(resp);
    }
    let response = match (method.as_str(), path) {
        // mcp-sdk feature 关闭时 /mcp 无协议引擎（rmcp 不编译），返回 410 Gone；
        // feature 开启时 /mcp 请求在上方已被 rmcp 旁路截走（不进入本 match）。
        ("POST", "/mcp") | ("GET", "/mcp") | ("DELETE", "/mcp") => json_response(
            StatusCode::GONE,
            &json!({
                "error": {
                    "code": -32001,
                    "message": "Gone: MCP 协议引擎未启用（编译时未开启 mcp-sdk feature）；开启后 /mcp 为 MCP 协议端点，/dsqp 为原生 DSQP 端点"
                }
            }),
        ),
        ("POST", "/dsqp") => {
            if !limiter.check(client_addr) {
                record_access_log(
                    &server.db.executor.audit_manager,
                    &method,
                    path,
                    agent_id,
                    "rate_limited",
                    client_addr,
                );
                return Ok(rate_limited_response());
            }
            http_dsqp::handle_dsqp_post(req, server, sessions).await?
        }
        ("GET", "/dsqp") => http_dsqp::handle_dsqp_get_sse(req, sessions).await?,
        ("DELETE", "/dsqp") => http_dsqp::handle_dsqp_delete(req, sessions).await?,
        // SQL 兼容插件端点（复用现有HTTP服务）
        #[cfg(feature = "sql-compat")]
        ("POST", "/sql") => {
            if !limiter.check(client_addr) {
                record_access_log(
                    &server.db.executor.audit_manager,
                    &method,
                    path,
                    agent_id,
                    "rate_limited",
                    client_addr,
                );
                return Ok(rate_limited_response());
            }
            http_sql::handle_sql_post_internal(req, server).await?
        }
        _ => not_found_response(),
    };
    // 认证+限流+路由完成 → 记 success（对齐 SM9 路径：handler 完成后才记）
    record_access_log(
        &server.db.executor.audit_manager,
        &method,
        path,
        agent_id,
        "success",
        client_addr,
    );
    Ok(response)
}

/// 协议端点（/mcp、/dsqp、/sql）的统一鉴权：失败则记录 auth_failed 并返回 401 响应。
///
/// 返回 `Some(401响应)` 表示拒绝（调用方直接返回）；返回 `None` 表示放行（不记录——
/// success 由调用方在限流+路由完成后统一记录，见 route_protocol_endpoints 尾部）。
fn auth_check_or_unauthorized<B>(
    req: &Request<B>,
    api_key: &Option<String>,
    server: &McpServer,
    method: &Method,
    path: &str,
    agent_id: &str,
    client_addr: &str,
) -> Option<Response<Full<Bytes>>>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    // plan31 2.1：全局 Key（check_auth）之外接受 per-user API Key（受限
    // Principal，RBAC 在闸门求值）——与 resolve_principal 的 Bearer 链一致。
    if !super::http_security::auth_pass_with_user_keys(req, api_key) {
        record_access_log(
            &server.db.executor.audit_manager,
            method,
            path,
            agent_id,
            "auth_failed",
            client_addr,
        );
        return Some(unauthorized_response());
    }
    None
}

/// Admin API 路由（`/api/*`）。所有端点统一要求鉴权（无免 auth 的 `/api/*` 端点）。
///
/// 鉴权在入口统一完成（`/api/*` 全部需要 auth）；rate-limit 仅对写密集/计算密集端点施加。
/// `method` 与 `path` 由调用方上层 match 的 guard（`path.starts_with("/api/")`）保证，
/// 此处从已移动的 `req` 重新派生（避免借用在跨 await 点存活）。
/// 复杂度来自 `/api/*` 端点的逐分支路由，属管理热路径。
#[allow(clippy::cognitive_complexity)]
async fn route_admin_api<B>(
    req: Request<B>,
    server: &McpServer,
    api_key: &Option<String>,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // /api/auth/*（plan31 2.1）：login 用户没有全局 API Key，必须在统一
    // 鉴权门**之前**拦截（借用判断路径，命中才 move req）；logout/me 只
    // 操作请求已持有的会话，同样免全局 Key。限流与访问记录在其内部接线。
    if req.uri().path().starts_with("/api/auth/") {
        return route_auth_api(req, server, limiter, client_addr).await;
    }
    // /api/* 端点统一鉴权（无免 auth 端点；Prometheus 的免 auth /metrics 已在上层分流）。
    // F3：此前认证失败零记录（最高权限面无审计迹），补齐 attempt→auth_failed/success 链。
    let method = req.method().clone();
    let path = req.uri().path();
    let agent_id = extract_agent_id(&req);
    if !check_auth(&req, api_key) {
        record_access_log(
            &server.db.executor.audit_manager,
            &method,
            path,
            &agent_id,
            "auth_failed",
            client_addr,
        );
        return Ok(unauthorized_response());
    }
    record_access_log(
        &server.db.executor.audit_manager,
        &method,
        path,
        &agent_id,
        "success",
        client_addr,
    );

    match (method.as_str(), path) {
        ("GET", "/api/info") => admin::system::handle_info(server),
        // 服务端启动 env 配置状态（plan26 4.3，只读 bool，不回传值）
        ("GET", "/api/system/env") => admin::system::handle_env_status(),
        ("GET", "/api/health") => admin::system::handle_health(server),
        ("GET", "/api/metrics") => admin::system::handle_metrics(server),
        // Dashboard JSON 口径（/api/metrics 是 Prometheus 文本，前端解析会炸）
        ("GET", "/api/metrics/json") => admin::system::handle_metrics_json(server),
        ("GET", "/api/cache/advice") => admin::system::handle_cache_advice(server),
        ("GET", "/api/config") => admin::config::handle_get_config(server),
        ("PUT", "/api/config") => admin::config::handle_put_config(req, server).await,
        ("POST", "/api/config/reload") => admin::config::handle_reload_config(req, server),
        // 生效配置 + 来源层（plan26 3.1）：default / toml|env / runtime
        ("GET", "/api/config/effective") => {
            admin::config_effective::handle_effective_config(server)
        }
        // 配置快照导出/导入 + 三层漂移（plan26 阶段 5）
        ("GET", "/api/config/snapshot") => admin::config_snapshot::handle_get_snapshot(server),
        ("POST", "/api/config/snapshot") => {
            admin::config_snapshot::handle_post_snapshot(req, server).await
        }
        ("GET", "/api/config/drift") => admin::config_snapshot::handle_drift(server),
        // hook 挂载只读视图（plan26 3.8）：插件范式自查入口
        ("GET", "/api/hooks") => admin::hooks::handle_hooks(server),
        // 速率限制（plan26 3.4）：window/max_requests A 类热调
        ("GET", "/api/limits") => admin::limits::handle_get_limits(),
        ("PUT", "/api/limits") => admin::limits::handle_put_limits(req).await,
        // 监控配置（plan26 3.5）：slow_query_threshold_ms A 类热调
        ("GET", "/api/monitoring") => admin::monitoring::handle_get_monitoring(server),
        ("PUT", "/api/monitoring") => admin::monitoring::handle_put_monitoring(req, server).await,
        // 慢查询日志（plan31 2.2）：环形快照 + 清空，阈值与上方热调联动
        ("GET", "/api/queries/slow") => admin::monitoring::handle_get_slow_queries(server),
        ("DELETE", "/api/queries/slow") => admin::monitoring::handle_clear_slow_queries(server),
        // ER 图（plan31 2.3）：实体关系全图（节点=表+字段摘要，边=关联）
        ("GET", "/api/schema/relations") => admin::schema::handle_schema_relations(server),
        // WAL/攒批窗口（plan26 3.6）：group-commit 批参数 A 类热调
        ("GET", "/api/wal") => admin::wal::handle_get_wal(server),
        ("PUT", "/api/wal") => admin::wal::handle_put_wal(req, server).await,
        // 会话管理（plan26 3.7）：列表（脱敏）/ 踢出（B 类 admin 门，句柄=seq）/ 清扫
        ("GET", "/api/sessions") => admin::sessions::handle_get_sessions(),
        ("POST", "/api/sessions/sweep") => admin::sessions::handle_sweep_sessions(),
        ("DELETE", p) if p.starts_with("/api/sessions/") => {
            // 踢出句柄是 seq 十进制数字（ASCII），无需 URL 解码
            let seq = p.trim_start_matches("/api/sessions/");
            admin::sessions::handle_delete_session(seq, crate::mcp::http_security::admin_gate(&req))
        }
        // GPU 加速（gpu feature 关闭时 404，与 crypto-gm 同款模式）
        ("GET", "/api/gpu") => {
            #[cfg(feature = "gpu")]
            {
                admin::gpu::handle_gpu_info()
            }
            #[cfg(not(feature = "gpu"))]
            {
                Ok(not_found_response())
            }
        }
        ("PUT", "/api/gpu/thresholds") => {
            #[cfg(feature = "gpu")]
            {
                admin::gpu::handle_set_thresholds(req).await
            }
            #[cfg(not(feature = "gpu"))]
            {
                Ok(not_found_response())
            }
        }
        // 国密
        ("GET", "/api/crypto") => {
            #[cfg(feature = "crypto-gm")]
            {
                admin::crypto::handle_crypto_info()
            }
            #[cfg(not(feature = "crypto-gm"))]
            {
                Ok(not_found_response())
            }
        }
        // 凭据 env 配置状态（只读 bool，不回传值）。与 crypto 模块同门控：
        // crypto-gm 关闭时整页端点 404（前端 Crypto 页本就依赖 /api/crypto）
        #[cfg(feature = "crypto-gm")]
        ("GET", "/api/crypto/env") => admin::crypto::handle_env_status(),
        // CryptoGuard 签名开关（B 类热调：权限门/审计随 plan26 1.3/1.4 补齐）
        #[cfg(feature = "crypto-gm")]
        ("PUT", "/api/crypto/sign") => admin::crypto::handle_sign_toggle(req, server).await,
        ("GET", "/api/crypto/sm9") => {
            #[cfg(feature = "crypto-gm")]
            {
                admin::crypto::handle_sm9_info()
            }
            #[cfg(not(feature = "crypto-gm"))]
            {
                Ok(not_found_response())
            }
        }
        // ============================================
        // 集群管理 API
        ("GET", "/api/cluster") => admin::cluster::handle_cluster_info(server),
        ("GET", "/api/cluster/nodes") => admin::cluster::handle_cluster_nodes(server),
        ("POST", "/api/cluster/scale") => admin::cluster::handle_cluster_scale(req, server).await,
        ("POST", "/api/cluster/drain") => admin::cluster::handle_cluster_drain(req, server).await,
        ("POST", "/api/cluster/backup") => admin::cluster::handle_cluster_backup(req, server).await,
        ("POST", "/api/cluster/restore") => {
            admin::cluster::handle_cluster_restore(req, server).await
        }
        // ============================================
        // 集群 / TransQL
        ("GET", "/api/transql") => {
            #[cfg(feature = "vector-search")]
            {
                admin::transql::handle_transql_info(server)
            }
            #[cfg(not(feature = "vector-search"))]
            {
                Ok(not_found_response())
            }
        }
        // ============================================
        // 用户与凭证管理（plan31 2.1；变更类走 B 类 admin 门，GET 只需全局 Key）
        ("GET", "/api/users") => admin::users::handle_list_users(server),
        ("POST", "/api/users") => {
            if let Some(resp) = admin_gate_denied(&req) {
                return Ok(resp);
            }
            admin::users::handle_create_user(req, server).await
        }
        (_, p) if p.starts_with("/api/users/") => {
            // /api/users/{id}（PUT/DELETE）、/api/users/{id}/credentials（GET/POST）、
            // /api/users/{id}/credentials/{cred_id}（DELETE）。
            // 路径参数转 owned：handler 调用 move req（同上方 path 的 E0505 注释）。
            let rest = p.trim_start_matches("/api/users/");
            let segs: Vec<String> = rest.split('/').map(String::from).collect();
            if method.as_str() != "GET"
                && let Some(resp) = admin_gate_denied(&req)
            {
                return Ok(resp);
            }
            match (method.as_str(), segs.as_slice()) {
                ("PUT", [uid]) => admin::users::handle_update_user(req, uid, server).await,
                ("DELETE", [uid]) => admin::users::handle_delete_user(req, uid, server).await,
                ("GET", [uid, c]) if c == "credentials" => {
                    admin::users::handle_list_credentials(uid)
                }
                ("POST", [uid, c]) if c == "credentials" => {
                    admin::users::handle_create_credential(req, uid, server).await
                }
                ("DELETE", [uid, c, cid]) if c == "credentials" => {
                    admin::users::handle_delete_credential(req, uid, cid, server).await
                }
                _ => Ok(not_found_response()),
            }
        }
        // 角色管理（plan31 2.1；变更类 B 类 admin 门）
        ("GET", "/api/roles") => admin::roles::handle_list_roles(server),
        ("POST", "/api/roles") => {
            if let Some(resp) = admin_gate_denied(&req) {
                return Ok(resp);
            }
            admin::roles::handle_create_role(req, server).await
        }
        (_, p) if p.starts_with("/api/roles/") => {
            let name = p.trim_start_matches("/api/roles/").to_string();
            if let Some(resp) = admin_gate_denied(&req) {
                return Ok(resp);
            }
            match method.as_str() {
                "PUT" => admin::roles::handle_update_role(req, &name, server).await,
                "DELETE" => admin::roles::handle_delete_role(req, &name, server).await,
                _ => Ok(not_found_response()),
            }
        }
        // ============================================
        _ => route_admin_api_ext(req, server, limiter, client_addr).await,
    }
}

/// B 类 admin 门的路由层判定（plan31 2.1）：Deny → 403 响应；Allow/DevAllowed → None。
fn admin_gate_denied<B>(req: &Request<B>) -> Option<Response<Full<Bytes>>> {
    match crate::mcp::http_security::admin_gate(req) {
        crate::mcp::http_security::AdminGateDecision::Deny(msg) => Some(json_response(
            StatusCode::FORBIDDEN,
            &json!({ "error": msg }),
        )),
        _ => None,
    }
}

/// /api/auth/*（plan31 2.1）：免全局 API Key 的认证端点，在 route_admin_api
/// 统一鉴权门之前拦截（调用方已用 starts_with 判定路径后才 move req 到此）。
///
/// - POST /api/auth/login：密码 → 会话 token（argon2 阻塞，spawn_blocking；
///   限流 + attempt/auth_failed/success 访问记录在此接线；等时防枚举在
///   admin::auth::login_blocking 内部）
/// - POST /api/auth/logout：吊销 `X-PKS-Session` 会话（幂等，不泄漏存在性）
/// - GET  /api/auth/me：当前请求身份（resolve_principal 三源链 + task-local）
async fn route_auth_api<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let agent_id = extract_agent_id(&req);
    let audit = &server.db.executor.audit_manager;

    match (method.as_str(), path.as_str()) {
        ("POST", "/api/auth/login") => {
            // 登录是暴力破解首选靶点：先限流（429 也记访问线），再记 attempt。
            if !limiter.check(client_addr) {
                record_access_log(
                    audit,
                    &method,
                    &path,
                    &agent_id,
                    "rate_limited",
                    client_addr,
                );
                return Ok(rate_limited_response());
            }
            record_access_log(audit, &method, &path, &agent_id, "attempt", client_addr);

            let body = match http_body_util::BodyExt::collect(req.into_body()).await {
                Ok(c) => c.to_bytes(),
                Err(_) => {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "login: body read error" }),
                    ));
                }
            };
            let (uid, pwd) = match serde_json::from_slice::<serde_json::Value>(&body) {
                Ok(v) => match (
                    v.get("user_id").and_then(|x| x.as_str()),
                    v.get("password").and_then(|x| x.as_str()),
                ) {
                    (Some(u), Some(p)) => (u.to_string(), p.to_string()),
                    _ => {
                        return Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            &json!({ "error": "login: user_id and password required" }),
                        ));
                    }
                },
                Err(_) => {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": "login: invalid JSON body" }),
                    ));
                }
            };
            let Some(store) = admin::sessions::try_global_sessions() else {
                return Ok(json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &json!({ "error": "session store unavailable" }),
                ));
            };
            // argon2 阻塞 ~几十 ms：放 blocking 线程池，不占 HTTP worker。
            let resp = match tokio::task::spawn_blocking(move || {
                admin::auth::login_blocking(&uid, &pwd, &store, None)
            })
            .await
            {
                Ok(r) => r?,
                // login_blocking 不应 panic；万一 panic 回 500（hyper::Error 无法
                // 从任意 io::Error 构造——不把 worker panic 伪装成连接错误）
                Err(e) => {
                    tracing::error!(error = %e, "login worker panicked");
                    json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &json!({ "error": "login worker failure" }),
                    )
                }
            };
            // 失败也记访问线（暴力破解信号：同一 client_addr 的 auth_failed 密度）。
            let status = if resp.status() == StatusCode::UNAUTHORIZED {
                "auth_failed"
            } else {
                "success"
            };
            record_access_log(audit, &method, &path, &agent_id, status, client_addr);
            Ok(resp)
        }
        ("POST", "/api/auth/logout") => {
            record_access_log(audit, &method, &path, &agent_id, "attempt", client_addr);
            let sid = req
                .headers()
                .get("x-pks-session")
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            let resp = match admin::sessions::try_global_sessions() {
                Some(store) => admin::auth::logout(&store, sid.as_deref())?,
                None => json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &json!({ "error": "session store unavailable" }),
                ),
            };
            record_access_log(audit, &method, &path, &agent_id, "success", client_addr);
            Ok(resp)
        }
        ("GET", "/api/auth/me") => {
            let (principal, source) = super::http_security::resolve_principal(&req);
            crate::auth::principal_context::scope(principal, async { admin::auth::me(source) })
                .await
        }
        _ => Ok(not_found_response()),
    }
}

/// Admin API 的 feature-gated 扩展端点（rate-limited 国密 + datafusion/object-store 端点）。
///
/// 拆出以控制 [`route_admin_api`] 的认知复杂度。这些端点要么需要 rate-limit，要么由
/// 非 default 的 feature 门控（default 构建下本函数体几乎为空）。`method`/`path`
/// 由 `req` 在函数内重新派生（避免借用在跨 await 点存活）。
async fn route_admin_api_ext<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // 国密 SM3/SM4/SM2（crypto-gm 开启才编译；需 rate-limit）
    #[cfg(feature = "crypto-gm")]
    {
        let method = req.method().clone();
        let path = req.uri().path();
        match (method.as_str(), path) {
            ("POST", "/api/crypto/sm3") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm3(req))
                    .await;
            }
            ("POST", "/api/crypto/sm4") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm4(req))
                    .await;
            }
            ("POST", "/api/crypto/sm2") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm2(req))
                    .await;
            }
            _ => {}
        }
    }
    // 非 crypto 的 feature-gated 端点
    route_admin_api_feature_gated(req, server, limiter, client_addr).await
}

/// rate-limit 门控的异步端点：先检查限流（未过返回 429），通过则执行 `f`。
async fn rate_limited_or<F, Fut>(
    limiter: &RateLimiter,
    client_addr: &str,
    f: F,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Response<Full<Bytes>>, hyper::Error>>,
{
    if !limiter.check(client_addr) {
        return Ok(rate_limited_response());
    }
    f().await
}

/// datafusion-integration / object-store 门控的 `/api/*` 端点。
///
/// 单独成函数：default 构建下整个函数体被 cfg 清空（仅剩 fallback），不贡献复杂度。
async fn route_admin_api_feature_gated<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // rate-limit 仅对写/计算密集端点施加（限流检查在各自分支内）
    let _ = limiter;
    let _ = client_addr;
    // default 构建下所有用到 server 的分支被 cfg 清空，防 unused 警告
    #[cfg(not(feature = "datafusion-integration"))]
    let _ = server;
    let method = req.method();
    let path = req.uri().path();
    match (method.as_str(), path) {
        // ============================================
        // 数据导入（Phase 2-3，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/upload") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_upload(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/preview") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_preview(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/execute") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_execute(req, server).await
        }
        // 数据导出（Phase 2，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/export/table") => admin::export::handle_export_table(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/export/query") => admin::export::handle_export_query(req, server).await,
        // ============================================
        // 迁移后验证 / 执行 / 回滚（Plan3，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/verify") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_verify(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/execute") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_execute(req, server).await
        }
        // 迁移调度规则 API（Plan3 七，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/schedules") => {
            admin::migration::handle_schedule_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/schedules") => {
            admin::migration::handle_schedule_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/migration/schedules") => {
            admin::migration::handle_schedule_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("PUT", "/api/migration/schedules") => {
            admin::migration::handle_schedule_update(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/schedules/trigger") => {
            admin::migration::handle_schedule_trigger(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/versions") => {
            admin::migration::handle_versions_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/versions/rollback") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_version_rollback(req, server).await
        }
        // ============================================
        // 冷层块备份 API（需 object-store feature）
        // 存储分层统计/连接测试（Dashboard StorageTier 页，需 object-store feature）
        #[cfg(feature = "object-store")]
        ("GET", "/api/storage/stats") => admin::storage::handle_storage_stats(server),
        #[cfg(feature = "object-store")]
        ("POST", "/api/storage/test") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::storage::handle_storage_test(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/backup/table") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_backup_table(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/backup/all") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_backup_all(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/restore/table") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_restore_table(req, server).await
        }
        // ============================================
        // 联邦查询 / 本地化 API（Phase 3）
        // admin::import 模块门控 datafusion-integration（依赖 DataFusion 外部表），
        // 故这 4 个路由与模块 cfg 对齐；单独开 sql-compat 时这些端点不编译。
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/localize") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_localize(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/copy") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_copy(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/query") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_query(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/foreign/stats") => admin::import::handle_foreign_stats(req, server).await,
        // 外部数据源注册/注销/测试/更新（Phase 3-4 增强）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/register") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_register(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/unregister") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_unregister(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/test") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_test(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("PUT", "/api/foreign/register") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_update(req, server).await
        }
        // ============================================
        // 映射模板 API（Phase 2-5，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/mapping/templates/save") => {
            admin::import::handle_template_save(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/mapping/templates") => admin::import::handle_template_list(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/mapping/templates/load") => {
            admin::import::handle_template_load(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/mapping/templates/delete") => {
            admin::import::handle_template_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/mapping/templates/use") => {
            admin::import::handle_template_use(req, server).await
        }
        // 迁移任务管理（Plan3 五）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/tasks/create") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/tasks") => admin::import::handle_task_list(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/tasks/detail") => {
            admin::import::handle_task_detail(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/tasks/status") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_status(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/migration/tasks/delete") => {
            admin::import::handle_task_delete(req, server).await
        }
        // 审计日志查询不依赖 datafusion（handler 已收编到 admin::audit，
        // 只读 audit_manager）——不随 datafusion-integration 门控，
        // 保证各部署形态下审计可见。
        ("GET", "/api/audit") => admin::audit::handle_audit_list(req, server).await,
        // 审计状态 + SM3 链校验（plan26 3.9）
        ("GET", "/api/audit/status") => admin::audit::handle_audit_status(server),
        ("POST", "/api/audit/verify") => admin::audit::handle_audit_verify(server),
        // ============================================
        _ => Ok(not_found_response()),
    }
}

/// GET /dsqp — SSE 连接（服务端推送 notifications）
#[allow(dead_code)] // 路由已切换 http_dsqp::handle_dsqp_get_sse（收割改写遗留，保留参考实现）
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
#[allow(dead_code)] // 路由已切换 http_dsqp::handle_dsqp_delete（收割改写遗留，保留参考实现）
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

/// 从 JSON-RPC body 提取 session_id（用于 auth 会话查找）。
///
/// 优先从 `params.session_id` 取，其次 `params.via.session_id`。
/// 批量请求取第一个元素的 session_id。
#[allow(dead_code)] // 会话提取已随 /dsqp 拆分在 http_dsqp 内联处理
fn extract_session_id(body_str: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body_str).ok()?;
    let obj = match v {
        serde_json::Value::Object(ref o) => o,
        serde_json::Value::Array(ref arr) => arr.first()?.as_object()?,
        _ => return None,
    };
    let params = obj.get("params")?.as_object()?;
    params
        .get("session_id")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| {
            params
                .get("via")
                .and_then(|v| v.get("session_id"))
                .and_then(|v| v.as_str().map(|s| s.to_string()))
        })
}

/// 处理批量 JSON-RPC 请求
/// 批量原生 DSQP 处理（/dsqp batch：数组逐条直调 call_dsqp）。
///
/// 收割改写：旧实现逐条借 handle_raw（JSON-RPC 分发器）——原生 body 必
/// -32700，批量转发链路同款静默丢结果；且 JSON-RPC batch 规范语义（jsonrpc
/// 字段回显/notification 过滤）不是 /dsqp（原生 DSQP 协议）的职责，这里只做
/// 数组解包 + 数量上限 + 逐条业务分发，错误形状沿用 error 对象透传给调用方。
/// [`doc(hidden)`] pub：/dsqp batch 信封处理的 fuzz 面外暴露（铁律 17 方案 2，
/// ArtNode 先例）——业务调用方仍走 handle_request 内部路径。
#[doc(hidden)]
pub fn handle_batch(body_str: &str, server: &McpServer) -> serde_json::Value {
    let requests: Vec<serde_json::Value> = match serde_json::from_str(body_str) {
        Ok(arr) => arr,
        Err(e) => {
            return json!({
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            });
        }
    };

    if requests.is_empty() {
        return json!({
            "error": { "code": -32600, "message": "Invalid Request: batch array must not be empty" }
        });
    }

    // 检查批量请求数量上限
    if requests.len() > MAX_BATCH_COUNT {
        return json!({
            "error": { "code": -32603, "message": format!("Batch too large: {} requests (max {})", requests.len(), MAX_BATCH_COUNT) }
        });
    }

    let responses: Vec<serde_json::Value> = requests
        .iter()
        .map(|r| match server.call_dsqp(r) {
            Ok(text) => serde_json::from_str(&text)
                .unwrap_or_else(|_| json!({"error": "response deserialization failed"})),
            Err(e) => json!({ "error": { "code": -32000, "message": e } }),
        })
        .collect();

    serde_json::Value::Array(responses)
}

/// 从请求头提取 session_id，若不存在则创建新 session
pub(super) fn extract_or_create_session<B>(req: &Request<B>, sessions: &SessionManager) -> String {
    if let Some(id) = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        && sessions.has(id)
    {
        return id.to_string();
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
#[allow(dead_code)] // 调用方随 /dsqp 收割迁至 http_dsqp；保留 Leader 重定向接线入口待重新接线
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
pub(super) fn handle_2pc_rpc(server: &McpServer, body_str: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = match serde_json::from_str(body_str) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let op = v.get("operation")?.as_str()?;
    match op {
        "_2pc_prepare" => two_pc_prepare(server, &v),
        "_2pc_commit" => two_pc_commit(server, &v),
        "_2pc_rollback" => two_pc_rollback(server, &v),
        _ => None,
    }
}

// 通过 PksDb.storage() 拿到顶层 StorageBackend（分布式模式下即 RemoteShardBackend），
// 它已委托 begin/commit/rollback 到本地 backend。下列三个处理器各自取一次 storage。
#[cfg(feature = "distributed")]
fn two_pc_prepare(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.begin(&txn_id) {
        Ok(_) => Some(json!({"vote": "ack"})),
        Err(e) => {
            tracing::warn!(txn_id = %txn_id, error = %e, "2PC prepare 失败");
            Some(json!({"vote": "nack"}))
        }
    }
}

#[cfg(feature = "distributed")]
fn two_pc_commit(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.commit(&txn_id) {
        Ok(()) => Some(json!({})),
        Err(e) => Some(json!({"error": e.to_string()})),
    }
}

#[cfg(feature = "distributed")]
fn two_pc_rollback(server: &McpServer, v: &serde_json::Value) -> Option<serde_json::Value> {
    let txn_id = v.get("txn_id")?.as_str()?.to_string();
    let storage = server.db.storage();
    match storage.rollback(&txn_id) {
        Ok(()) => Some(json!({})),
        Err(e) => Some(json!({"error": e.to_string()})),
    }
}

#[cfg(not(feature = "distributed"))]
pub(super) fn handle_2pc_rpc(_server: &McpServer, _body_str: &str) -> Option<serde_json::Value> {
    None
}

/// 从 DSQP / MCP 请求 body 提取 operation 字段
///
/// 兼容三种格式：
/// - DSQP 单条：`{ "operation": "insert", ... }`
/// - DSQP 批量：`[{ "operation": "insert" }, ...]`（取首条）
/// - MCP tools/call：`{ "method": "tools/call", "params": { "arguments": { "operation": "insert" } } }`
#[cfg(feature = "distributed")]
#[allow(dead_code)] // check_leader_redirect 的判写助手（随其保留）
fn extract_dsqp_operation(body_str: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body_str).ok()?;

    // DSQP 单条
    if let Some(op) = v.get("operation").and_then(|o| o.as_str()) {
        return Some(op.to_string());
    }

    // MCP tools/call
    if v.get("method").and_then(|m| m.as_str()) == Some("tools/call")
        && let Some(op) = v
            .pointer("/params/arguments/operation")
            .and_then(|o| o.as_str())
    {
        return Some(op.to_string());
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
// GET /dsqp/events/:subscription_id 的实现在 http_dsqp::handle_sse_events
//（D9 收口：本文件曾有一份完整但未路由的死代码副本，已并入 http_dsqp）。

#[cfg(test)]
mod http_route_probe_tests {
    use super::*;
    use crate::mcp::server::McpServer;
    use crate::auth::session::SessionStore;

    async fn dispatch(
        method: &str,
        path: &str,
        server: &McpServer,
    ) -> Response<Full<Bytes>> {
        let sessions = SessionManager::new();
        let auth_sessions = SessionStore::with_policy(
            crate::auth::session::DEFAULT_SESSION_TTL_SECS,
            crate::auth::session::DEFAULT_MAX_SESSIONS_PER_PRINCIPAL,
            crate::auth::session::SessionPolicy::default(),
        );
        let sm9: Sm9AuthRef = Default::default();
        let limiter = RateLimiter::new(
            crate::protocol::rate_limiter::RateLimitConfig::default(),
        );
        let req = Request::builder()
            .method(method)
            .uri(path)
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        handle_request(
            req,
            server,
            &sessions,
            &None,
            &limiter,
            "127.0.0.1:0",
            &auth_sessions,
            &sm9,
        )
        .await
        .expect("router 不报传输错")
    }

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn unknown_path_returns_404_family() {
        // 产品行为：未知路径命中静态服务兜底（SPA fallback 200）或 404——锁不 panic + 非 5xx
        let resp = dispatch("GET", "/no_such_path_at_all", &server()).await;
        assert!(
            !resp.status().is_server_error(),
            "未知路径不 5xx: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn health_endpoint_reachable() {
        let resp = dispatch("GET", "/health", &server()).await;
        assert_ne!(resp.status(), StatusCode::NOT_FOUND, "/health 应被路由");
        assert!(resp.status().is_success(), "{}", resp.status());
    }

    #[tokio::test]
    async fn method_mismatch_not_500() {
        // DELETE /health：方法不匹配 → 4xx（非 500 panic）
        let resp = dispatch("DELETE", "/health", &server()).await;
        assert!(!resp.status().is_server_error(), "{}", resp.status());
    }
}
