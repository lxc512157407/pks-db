use super::*;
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

