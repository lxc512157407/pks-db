//! SM9 用户认证中间件（HTTP 请求层）。
//!
//! 把"死"的 `SessionStore` 接到请求路径，让 SM9 用户认证真正生效。
//!
//! # 流程
//!
//! 1. `classify_auth(req)` 判定 `ApiKey` / `Sm9` / `None`
//! 2. `Sm9` 路径：move 前提取 SM9 头 + 读 body → `canonical_request` → `verify_request`
//!    → `SessionStore::get`(复用) 或 `issue`(首次)
//! 3. 验签通过：用 `Request::from_parts` 重组 Request（body 零拷贝克隆）交给下游 handler
//! 4. `scope_principal(Some(principal), handler)` 注入 task-local
//!
//! # 非破坏
//!
//! - API Key 路径（`Bearer`）原样透传，不受本中间件影响
//! - 未配置 `PKS_SM9_MASTER_PUBLIC` 时 `sm9_auth=None`，SM9 请求直接 401

use crate::auth::principal_context;
use crate::auth::session::{SessionPolicy, SessionStore};
#[cfg(test)]
use crate::auth::sm9_auth::{self, Sm9Credential};
use crate::auth::sm9_auth::{
    HEADER_SESSION_ID, HEADER_SM9_NONCE, HEADER_SM9_ROLES, HEADER_SM9_SIGNATURE,
    HEADER_SM9_TIMESTAMP, Sm9Authenticator, build_sm9_credential, canonical_request,
    parse_sm9_scheme,
};
use crate::auth::{Principal, PrincipalKind};
use crate::error::{PksError, PksResult};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use std::sync::Arc;

use super::http_helpers::unauthorized_response;
use super::http_security::{AuthMethod, classify_auth};

/// SM9 认证结果 —— dispatcher 据此决定放行/拒绝/包裹 scope_principal。
/// 变体尺寸差异可接受：每请求构造一次，非热路径批量对象。
#[allow(clippy::large_enum_variant)]
pub enum Sm9AuthOutcome {
    /// 非 SM9 请求（ApiKey / None）—— 透传原 Request，不做 SM9 处理
    Passthrough,
    /// SM9 验签成功 —— 已验证 Principal + 会话 id + 重组后的 Request（body 已还原）
    Authenticated {
        principal: Principal,
        session_id: String,
        /// session 是否本次新建（首次认证）；后续请求带 X-PKS-Session 复用
        session_new: bool,
        /// 最近一次完整 SM9 验签时间（freshness 钩子据此判断敏感操作窗口）
        last_auth: u64,
        /// 新鲜度策略（随会话快照注入 task-local）
        policy: SessionPolicy,
        /// 重组后的 Request（headers + 还原的 Full<Bytes> body），可直接交给下游 handler
        req: Request<Full<Bytes>>,
    },
}

/// 对单个请求做 SM9 认证分流。
///
/// - `sm9_auth = None`（未配置 master_public）时，SM9 请求直接返回 401 响应；
///   ApiKey/None 透传。
/// - `sm9_auth = Some` 时，SM9 请求走完整验签 + 会话流程。
///
/// 返回 `Ok(outcome)` 表示认证处理完毕（含 401 响应在 outcome 里）；`Err` 表示
/// 内部错误（如 body 读取 IO 错误）。
pub async fn authenticate<B>(
    req: Request<B>,
    sm9_auth: &Option<Arc<Sm9Authenticator>>,
    session_store: &SessionStore,
) -> Result<Sm9AuthOutcome, Response<Full<Bytes>>>
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    match classify_auth(&req) {
        AuthMethod::ApiKey | AuthMethod::None => Ok(Sm9AuthOutcome::Passthrough),
        AuthMethod::Sm9 => {
            // 未配置 master_public → SM9 不可用
            if sm9_auth.is_none() {
                return Err(sm9_unavailable_response());
            }
            authenticate_sm9(req, sm9_auth.as_ref().unwrap(), session_store)
                .await
                .map_err(|e| {
                    tracing::warn!(error = %e, "SM9 用户认证失败");
                    unauthorized_response()
                })
        }
    }
}

/// SM9 完整验签 + 会话流程（内部）。
async fn authenticate_sm9<B>(
    req: Request<B>,
    auth: &Sm9Authenticator,
    session_store: &SessionStore,
) -> PksResult<Sm9AuthOutcome>
where
    B: BodyExt + Send + Unpin,
{
    // 1. move 前提取所有需要的 header + method/path（req.collect 会消费 req）
    let path = req.uri().path().to_string();
    let method = req.method().as_str().to_string();
    let (id, ts, nonce, sig, roles, existing_session) = {
        let headers = req.headers();
        let auth_header = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let id = parse_sm9_scheme(auth_header)?;
        let ts = header_str(headers, HEADER_SM9_TIMESTAMP).map(|s| s.to_string());
        let nonce = header_str(headers, HEADER_SM9_NONCE).map(|s| s.to_string());
        let sig = header_str(headers, HEADER_SM9_SIGNATURE)
            .ok_or_else(|| PksError::ValidationError("missing X-PKS-Signature header".into()))?
            .to_string();
        let roles = header_str(headers, HEADER_SM9_ROLES).map(|s| s.to_string());
        let existing_session = header_str(headers, HEADER_SESSION_ID).map(|s| s.to_string());
        (id, ts, nonce, sig, roles, existing_session)
    };
    let cred = build_sm9_credential(&id, ts, nonce, &sig, roles)?;

    // 2. 拆 (parts, body)，读 body
    let (parts, body) = req.into_parts();
    let body_bytes = body
        .collect()
        .await
        .map_err(|_| PksError::Internal("failed to read request body".into()))?
        .to_bytes();

    // 3. canonical_request + verify_request
    let canonical = canonical_request(&method, &path, cred.timestamp, &cred.nonce, &body_bytes);
    let principal = auth.verify_request(
        &cred.id,
        &canonical,
        &cred.signature,
        cred.timestamp,
        &cred.nonce,
        PrincipalKind::Agent, // HTTP 入口天然是 Agent
    )?;

    // 4. 会话：有 X-PKS-Session → 复用；无 → issue
    //    get_session 同时校验过期 + 拿 last_auth（freshness 钩子需要）
    let policy = session_store.policy();
    let (session_id, session_new, last_auth) = match existing_session {
        Some(sid) => {
            // 复用：能 get_session 到说明会话有效（含 idle/TTL）；get 不到则重发
            match session_store.get_session(&sid) {
                Some(s) => (sid.to_string(), false, s.last_auth),
                None => {
                    // 旧会话已失效，但本次 SM9 验签已通过，直接发新会话
                    let s = session_store.issue(principal.clone());
                    (s.id, true, s.last_auth)
                }
            }
        }
        None => {
            let s = session_store.issue(principal.clone());
            (s.id, true, s.last_auth)
        }
    };

    // 5. 重组 Request（body 还原，零拷贝 Bytes clone）
    let req = Request::from_parts(parts, Full::new(body_bytes));

    Ok(Sm9AuthOutcome::Authenticated {
        principal,
        session_id,
        session_new,
        last_auth,
        policy,
        req,
    })
}

/// 取 header 值为 &str（不存在返回 None）。
fn header_str<'a>(headers: &'a hyper::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// SM9 未启用时的响应（提示需配置 PKS_SM9_MASTER_PUBLIC）。
fn sm9_unavailable_response() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .body(Full::new(Bytes::from_static(
            b"SM9 authentication requested but PKS_SM9_MASTER_PUBLIC not configured",
        )))
        .unwrap()
}

/// SM9 请求的完整分发入口（由 http.rs 的 handle_request 在判定为 SM9 scheme 时调用）。
///
/// 流程：`authenticate` 读 body 验签 + issue/get 会话 → 重组 `Request<Full<Bytes>>`
/// → 按 path 分发到对应下游 handler（在 `scope_with_auth` 内执行，同时注入 Principal
/// 以及会话新鲜度快照，供 leader_dml 前置的 freshness 钩子消费）→ 给响应附上
/// `X-PKS-Session` 头（客户端后续请求带上即复用会话，免去重复验签）。
///
/// 仅处理 POST `/dsqp` `/sql` 两个带 body 的端点；其余 SM9 请求返回 404。
/// 限流（limiter）照常作用，与 API Key 路径一致。
#[allow(clippy::too_many_arguments)] // 分发入口的完整依赖面（server/sessions/limiter/session_store）
pub async fn dispatch_sm9<B>(
    req: Request<B>,
    server: &super::server::McpServer,
    sessions: &super::http_session::SessionManager,
    _api_key: &Option<String>,
    limiter: &crate::protocol::rate_limiter::RateLimiter,
    client_addr: &str,
    session_store: &SessionStore,
    sm9_auth: &Option<Arc<Sm9Authenticator>>,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    let path = req.uri().path().to_string();

    // ② 访问记录（认证之前，凡到即记）：经统一钩子 registry 触发 on_access。
    // agent_id 从**未验签**的 Authorization 头提取（仅追溯用，不代表已认证）。
    // 关键：访问记录的本质是"有人来访问了，还没验证"——必须在 authenticate 之前。
    let agent_id = super::http::extract_agent_id(&req);
    let access_ctx = crate::hooks::AccessCtx {
        method: "POST".into(),
        path: path.clone(),
        agent_id: agent_id.clone(),
        ip: Some(client_addr.into()),
        principal_id: None,
        // plan24 P0b：JWT 钩子验签输入——SM9 中间件路径同样透传原始凭证
        credential: req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
    };
    if let Some(reg) = server.db.hook_registry() {
        reg.run_on_access(&access_ctx, crate::hooks::AccessResult::Attempt);
    }

    // 1. 认证（读 body + 验签 + 会话）；失败 → 401 + 经钩子记 auth_failed
    let outcome = match authenticate(req, sm9_auth, session_store).await {
        Ok(o) => o,
        Err(resp) => {
            if let Some(reg) = server.db.hook_registry() {
                reg.run_on_access(&access_ctx, crate::hooks::AccessResult::AuthFailed);
            }
            return Ok(resp);
        }
    };

    // 非 SM9 不应进入此函数（调用方已按 classify_auth 过滤），防御性处理
    let (principal, session_id, session_new, last_auth, policy, req) = match outcome {
        Sm9AuthOutcome::Authenticated {
            principal,
            session_id,
            session_new,
            last_auth,
            policy,
            req,
        } => (principal, session_id, session_new, last_auth, policy, req),
        Sm9AuthOutcome::Passthrough => {
            // 理论不可达：classify_auth 已判定 Sm9 才进入此函数，防御性记 auth_failed
            if let Some(reg) = server.db.hook_registry() {
                reg.run_on_access(&access_ctx, crate::hooks::AccessResult::AuthFailed);
            }
            return Ok(super::http_helpers::unauthorized_response());
        }
    };

    // 2. 限流（与 API Key 路径一致）；超限 → 429 + 经钩子记 rate_limited
    if !limiter.check(client_addr) {
        if let Some(reg) = server.db.hook_registry() {
            reg.run_on_access(&access_ctx, crate::hooks::AccessResult::RateLimited);
        }
        return Ok(super::http_helpers::rate_limited_response());
    }

    // 3. 在 scope_with_auth 内分发到下游 handler（同时注入 task-local Principal
    //    + 会话新鲜度快照，供 leader_dml 前置的 freshness 钩子消费）
    use hyper::Method;
    let p_for_dispatch = path.clone();
    let principal_for_scope = Some(principal.clone());
    let auth_snapshot = Some(principal_context::AuthSnapshot {
        session_id: session_id.clone(),
        last_auth,
        policy,
    });
    let mut resp = principal_context::scope_with_auth(principal_for_scope, auth_snapshot, async {
        match (Method::POST, p_for_dispatch.as_str()) {
            // 收割（plan24）：旧 /mcp 引擎已删（主路由 410），SM9 面只留 /dsqp 与
            // /sql；MCP 协议（含 SM9 认证）走 /mcp 旁路（http.rs Wave A 接线）。
            (_, "/dsqp") => super::http_dsqp::handle_dsqp_post(req, server, sessions).await,
            #[cfg(feature = "sql-compat")]
            (_, "/sql") => super::http_sql::handle_sql_post_internal(req, server).await,
            _ => Ok(super::http_helpers::not_found_response()),
        }
    })
    .await?;

    // 4. 响应附 X-PKS-Session（新会话时客户端需拿到 id；复用时也回显便于客户端确认）
    //    session_new 标记便于调试；正式协议里客户端只认 X-PKS-Session 值。
    if let Ok(val) = hyper::header::HeaderValue::from_str(&session_id) {
        resp.headers_mut().insert(HEADER_SESSION_ID, val);
    }
    if session_new {
        resp.headers_mut().insert(
            "x-pks-session-new",
            hyper::header::HeaderValue::from_static("1"),
        );
    }

    // ② 访问记录：认证 + 限流均通过 → 经钩子记 success（用已验证的 principal.id）
    if let Some(reg) = server.db.hook_registry() {
        let ctx_with_principal = crate::hooks::AccessCtx {
            principal_id: Some(principal.id.clone()),
            ..access_ctx
        };
        reg.run_on_access(&ctx_with_principal, crate::hooks::AccessResult::Success);
    }

    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::session::SessionStore;
    use crate::crypto::sm9::{Sm9MasterKey, Sm9Signature};

    /// 构造一个带完整 SM9 头的合法请求（用真实签名）。
    fn make_signed_request(
        _auth: &Sm9Authenticator,
        master: &Sm9MasterKey,
        id: &str,
        body: &[u8],
        method: &str,
        path: &str,
        now: u64,
        nonce: &str,
    ) -> (Request<Full<Bytes>>, Sm9Credential) {
        use base64::Engine;
        let user_key = master.generate_user_key(id.as_bytes()).unwrap();
        let canonical = canonical_request(method, path, now, nonce, body);
        let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("SM9 id={id}"))
            .header(HEADER_SM9_TIMESTAMP, now.to_string())
            .header(HEADER_SM9_NONCE, nonce)
            .header(HEADER_SM9_SIGNATURE, sig_b64)
            .header(HEADER_SM9_ROLES, "admin")
            .body(Full::new(Bytes::copy_from_slice(body)))
            .unwrap();
        let cred = Sm9Credential {
            id: id.to_string(),
            timestamp: now,
            nonce: nonce.to_string(),
            signature: sig,
            roles: vec!["admin".into()],
        };
        (req, cred)
    }

    #[tokio::test]
    async fn sm9_valid_request_authenticates_and_issues_session() {
        let master = Sm9MasterKey::generate().unwrap();
        let auth = Sm9Authenticator::new(master.master_public);
        let store = SessionStore::default();
        let id = "agent@t1";
        let body = br#"{"operation":"select"}"#;
        let now = sm9_auth::now_secs();
        let (req, _cred) =
            make_signed_request(&auth, &master, id, body, "POST", "/dsqp", now, "n1");

        let outcome = authenticate(req, &Some(Arc::new(auth)), &store).await;
        match outcome {
            Ok(Sm9AuthOutcome::Authenticated {
                principal,
                session_id,
                session_new,
                ..
            }) => {
                assert_eq!(principal.id, "agent@t1");
                assert!(session_new, "首次应新建会话");
                assert!(!session_id.is_empty());
                assert!(store.get(&session_id).is_some(), "会话应已存入 store");
            }
            other => panic!(
                "合法 SM9 请求应认证成功，实际 {:?}",
                other.map(|_| "").err()
            ),
        }
    }

    #[tokio::test]
    async fn sm9_tampered_body_rejected() {
        let master = Sm9MasterKey::generate().unwrap();
        let auth = Sm9Authenticator::new(master.master_public);
        let store = SessionStore::default();
        let id = "agent@t1";
        // 签名时 body=A，实际发 body=B（篡改）
        let (mut req, _cred) = make_signed_request(
            &auth,
            &master,
            id,
            br#"{"operation":"select"}"#,
            "POST",
            "/dsqp",
            sm9_auth::now_secs(),
            "n2",
        );
        // 篡改 body
        *req.body_mut() = Full::new(Bytes::from_static(br#"{"operation":"delete"}"#));
        let outcome = authenticate(req, &Some(Arc::new(auth)), &store).await;
        assert!(outcome.is_err(), "篡改 body 后应验签失败 → 401");
    }

    #[tokio::test]
    async fn apikey_passthrough() {
        let auth = Sm9Authenticator::new(Sm9MasterKey::generate().unwrap().master_public);
        let store = SessionStore::default();
        let req = Request::builder()
            .method("POST")
            .uri("/dsqp")
            .header("authorization", "Bearer my-key")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let outcome = authenticate(req, &Some(Arc::new(auth)), &store).await;
        assert!(matches!(outcome, Ok(Sm9AuthOutcome::Passthrough)));
    }

    #[tokio::test]
    async fn sm9_unavailable_when_not_configured() {
        let store = SessionStore::default();
        let req = Request::builder()
            .method("POST")
            .uri("/dsqp")
            .header("authorization", "SM9 id=x")
            .header(HEADER_SM9_TIMESTAMP, "1")
            .header(HEADER_SM9_NONCE, "n")
            .header(HEADER_SM9_SIGNATURE, "AA==")
            .body(Full::new(Bytes::new()))
            .unwrap();
        // sm9_auth = None
        let outcome = authenticate(req, &None, &store).await;
        assert!(outcome.is_err(), "未配置 master_public 应 401");
    }

    #[tokio::test]
    async fn session_reuse_avoids_reissue() {
        let master = Sm9MasterKey::generate().unwrap();
        // 两次请求用同一 master_public 构造的 authenticator；nonce 不同（na/nb），
        // 故 ReplayWindow 无需跨请求共享缓存。
        let auth1 = Sm9Authenticator::new(master.master_public);
        let auth2 = Sm9Authenticator::new(master.master_public);
        let store = SessionStore::default();
        let id = "agent@t1";
        let body = br#"{}"#;
        let now = sm9_auth::now_secs();

        // 第一次：issue 一个会话
        let (req1, _) = make_signed_request(&auth1, &master, id, body, "POST", "/dsqp", now, "na");
        let o1 = authenticate(req1, &Some(Arc::new(auth1)), &store)
            .await
            .unwrap();
        let sid = match o1 {
            Sm9AuthOutcome::Authenticated { session_id, .. } => session_id,
            _ => panic!(),
        };

        // 第二次：带上 X-PKS-Session，应复用（session_new=false）
        let (mut req2, _) =
            make_signed_request(&auth2, &master, id, body, "POST", "/dsqp", now, "nb");
        req2.headers_mut().insert(
            HEADER_SESSION_ID,
            hyper::header::HeaderValue::from_str(&sid).unwrap(),
        );
        let o2 = authenticate(req2, &Some(Arc::new(auth2)), &store)
            .await
            .unwrap();
        match o2 {
            Sm9AuthOutcome::Authenticated {
                session_new,
                session_id,
                ..
            } => {
                assert!(!session_new, "带有效 session_id 应复用而非重发");
                assert_eq!(session_id, sid);
            }
            _ => panic!(),
        }
    }
}
