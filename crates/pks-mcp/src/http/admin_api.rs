use super::*;
/// 协议端点（/mcp、/dsqp、/sql）的统一鉴权：失败则记录 auth_failed 并返回 401 响应。
///
/// 返回 `Some(401响应)` 表示拒绝（调用方直接返回）；返回 `None` 表示放行（不记录——
/// success 由调用方在限流+路由完成后统一记录，见 route_protocol_endpoints 尾部）。
pub(crate) fn auth_check_or_unauthorized<B>(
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
pub(crate) async fn route_admin_api<B>(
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
        return route_auth_api(req, server, limiter, client_addr, api_key).await;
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
pub(crate) fn admin_gate_denied<B>(req: &Request<B>) -> Option<Response<Full<Bytes>>> {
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
pub(crate) async fn route_auth_api<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
    api_key: &Option<String>,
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
            let (principal, source) = super::http_security::resolve_principal(&req, api_key);
            crate::auth::principal_context::scope(principal, async { admin::auth::me(source) })
                .await
        }
        _ => Ok(not_found_response()),
    }
}

