use super::*;
/// SPA 路由判定：排除 API/协议/指标端点后的 GET 路径交给前端路由。
/// 未知 /api/* 不在此列（上方 /api/ 分支已捕获并由 admin 路由返 404 JSON）。
#[cfg(feature = "http-server")]
pub(crate) fn is_spa_route(path: &str) -> bool {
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
pub(crate) async fn route_protocol_endpoints<B>(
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
            http_dsqp::handle_dsqp_post(req, server, sessions, api_key).await?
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
            http_sql::handle_sql_post_internal(req, server, api_key).await?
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

