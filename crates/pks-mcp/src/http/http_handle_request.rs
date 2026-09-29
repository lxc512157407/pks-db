//! HTTP 请求处理（自 http/server.rs 1:1 下沉）：handle_request。

use super::*;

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
        // （/metrics 的免 auth 分支已删——codeview 2026-09-29：上方 :79 的
        // check_auth 分支先命中，这里恒不可达。指标含集群拓扑，鉴权与协议
        // 端点同门是有意设计；K8s scraper 在 scrape_config 配同 key 即可。
        // 保留死分支会让未来重构误开匿名指标面。）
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
