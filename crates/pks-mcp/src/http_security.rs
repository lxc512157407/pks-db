//! HTTP 安全和认证模块
//!
//! 提供API密钥认证、CORS策略、安全限制等功能。

use hyper::header::HeaderValue;
use hyper::{Request, Response};
use subtle::ConstantTimeEq;

/// 读取 CORS 允许的 Origin 白名单（PKS_SERVER_ALLOWED_ORIGINS，逗号分隔）。
///
/// `None` 表示未配置：默认仅允许 localhost/127.0.0.1 来源（开发友好 + 安全）。
/// `Some` 表示使用白名单模式：仅回显列表内的 Origin。
/// 两种模式均不发 `Allow-Credentials`，浏览器跨域读受 API Key 认证保护。
pub fn cors_allowed_origins() -> Option<Vec<String>> {
    use std::sync::OnceLock;
    static ALLOWED: OnceLock<Option<Vec<String>>> = OnceLock::new();
    ALLOWED
        .get_or_init(|| {
            std::env::var("PKS_SERVER_ALLOWED_ORIGINS").ok().map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        })
        .clone()
}

/// 响应 CORS 后处理：默认仅允许 localhost 来源，配置白名单后按白名单过滤。
///
/// 安全模型：
/// - 未配置 `PKS_SERVER_ALLOWED_ORIGINS` → 仅回显 localhost/127.0.0.1 来源（开发友好）
/// - 已配置 → 仅回显白名单内的 Origin
/// - 均不发 `Allow-Credentials`，浏览器跨域读受 API Key 认证保护
pub fn apply_cors_policy(
    resp: &mut Response<http_body_util::Full<hyper::body::Bytes>>,
    origin: Option<&str>,
) {
    apply_cors_headers(resp.headers_mut(), origin);
}

/// [`apply_cors_policy`] 的 HeaderMap 形态：流式 body（BoxBody/SSE）响应无法走
/// 吃 `Full<Bytes>` 的签名（/mcp rmcp 旁路、SSE 进度旁路同需求），核心策略
/// 抽到这里，两种 body 形态共用同一白名单逻辑。
pub fn apply_cors_headers(headers: &mut hyper::HeaderMap, origin: Option<&str>) {
    let allowed = cors_allowed_origins();
    headers.remove("access-control-allow-origin");
    headers.remove("access-control-allow-methods");
    headers.remove("access-control-allow-headers");

    let origin = match origin {
        Some(o) => o,
        None => return,
    };

    // 检查 origin 是否在允许列表中
    let is_allowed = allowed
        .as_ref()
        .map(|list| list.iter().any(|a| a == origin))
        .unwrap_or_else(|| is_localhost_origin(origin));

    if is_allowed {
        if let Ok(val) = HeaderValue::from_str(origin) {
            headers.insert("access-control-allow-origin", val);
        }
        headers.insert(
            "access-control-allow-methods",
            HeaderValue::from_static("POST, GET, DELETE, OPTIONS"),
        );
        headers.insert(
            "access-control-allow-headers",
            HeaderValue::from_static("Content-Type, Accept, Mcp-Session-Id, Authorization"),
        );
    }
}

/// 判断 origin 是否为 localhost 开发来源
fn is_localhost_origin(origin: &str) -> bool {
    origin.starts_with("http://localhost:")
        || origin.starts_with("http://127.0.0.1:")
        || origin == "http://localhost"
        || origin == "http://127.0.0.1"
}

/// 检查请求认证状态
///
/// 返回 true 表示通过（或未启用认证），false 表示拒绝
pub fn check_auth<B>(req: &Request<B>, api_key: &Option<String>) -> bool {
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

    // 支持 "Bearer <key>" 格式（RFC 6750: scheme 大小写不敏感）
    let provided = if auth_header.len() >= 7 && auth_header[..7].eq_ignore_ascii_case("Bearer ") {
        &auth_header.as_bytes()[7..]
    } else {
        // 也支持原始 key（无 Bearer 前缀，向后兼容）
        auth_header.as_bytes()
    };

    // 常量时间比较，防止计时侧信道攻击
    provided.ct_eq(expected).into()
}

/// 请求身份统一解析（plan31 2.1）：HTTP 面三源优先级链。
///
/// 1. `X-PKS-Session`（密码登录 / SM9 会话）→ SessionStore::get +
///    UserRegistry 实时刷新 roles/enabled（禁用、改角色、吊销即时生效）
/// 2. `Authorization: Bearer` → per-user API Key 先行验证（有效则得到
///    受限 Principal——RBAC 按其角色求值）
/// 3. Bearer 非 per-user Key → 全局 API Key 持有者 ≡ super_admin
///    （principal.rs 既有等价；dev 无 Key 模式沿用同语义）
///
/// 返回 `(principal, auth_source)`；auth_source 供 /api/auth/me 与
/// 访问记录标注。信任边界：调用方已过入口门（check_auth 或
/// [`auth_pass_with_user_keys`]）——本函数只解析身份，不做拒绝。
///
/// `api_key` 为服务端配置的全局 Key（与入口门同一份），P1-X3 起用于
/// 收窄超管兜底（见函数内注释）。
pub fn resolve_principal<B>(
    req: &Request<B>,
    api_key: &Option<String>,
) -> (Option<crate::auth::Principal>, &'static str) {
    // 1. 会话头（优先级最高——登录态明确；无效/过期会话回退 Bearer 链）
    if let Some(sid) = req
        .headers()
        .get("x-pks-session")
        .and_then(|v| v.to_str().ok())
        && let Some(store) = crate::mcp::admin::sessions::try_global_sessions()
        && let Some(p) = session_principal(&store, sid)
    {
        return (Some(p), "session");
    }
    // 2/3/4. Bearer 链：per-user Key → JWT/OAuth（plan24 P0b，插件式，
    //     见 authenticate_oauth 文档）→ 全局 Key ≡ super_admin。
    //     JWT 分支失败即整体拒绝（fail-closed），不回落全局 Key。
    if let Some(bearer) = bearer_value(req) {
        if let Some(p) = crate::auth::user_registry::global().verify_api_key(&bearer) {
            return (Some(p), "api_key");
        }
        #[cfg(feature = "auth-oauth")]
        if let Some(oauth) = authenticate_oauth(req) {
            return match oauth {
                Ok(p) => (Some(p), "oauth"),
                Err(e) => {
                    tracing::warn!(error = %e, "oauth bearer rejected (fail-closed)");
                    (None, "jwt_rejected")
                }
            };
        }
        // P1-X3（codeview 2026-09-27）：超管兜底收窄——仅当 Bearer 与已配置的
        // 全局 Key 常数时间匹配，或纯 dev 模式（未配全局 Key 且用户注册表为空）
        // 时成立。修复前：只配 per-user Key（无全局 Key）时入口门 check_auth
        // 恒真，`Bearer garbage` 走到这里直接提权超管，per-user RBAC 全线旁路。
        // 修复后垃圾 Bearer 按 anonymous 返回——调用方 scope(None/anonymous)，
        // 写路径被 RBAC fail-closed 拒绝。
        let global_matched: bool = match api_key {
            Some(k) => bearer.as_bytes().ct_eq(k.as_bytes()).into(),
            None => false,
        };
        if global_matched || is_pure_dev_mode(api_key) {
            return (
                Some(crate::auth::Principal::super_admin("api-key-holder")),
                "api_key",
            );
        }
        return (None, "anonymous");
    }
    (None, "anonymous")
}

/// 纯 dev 模式判定（P1-X3）：未配置全局 API Key **且** 用户注册表无任何
/// 用户。此时沿用历史语义「无 Key 模式 Bearer 持有者 ≡ 超管」；一旦配置了
/// per-user 用户/Key，dev 宽松语义即关闭（注册表非空 = 运维已表达 RBAC
/// 意图，匿名/垃圾凭证不得再提权）。
pub fn is_pure_dev_mode(api_key: &Option<String>) -> bool {
    api_key.is_none() && crate::auth::user_registry::global().list_users().is_empty()
}

/// 请求是否以「全局集群 Key」身份通过认证（P0-A，codeview 2026-09-29）。
///
/// 集群成员判据（与 [`resolve_principal`] 的超管兜底同一口径，P1-X3）：
/// - Bearer 与服务端全局 Key **常数时间**匹配；或
/// - 纯 dev 模式（未配全局 Key 且用户注册表为空——无 RBAC 语境，
///   转发身份还原与既有 dev 语义一致）。
///
/// **用途**：`/dsqp` 的 body `via_principal`（集群转发身份还原）只在此判定
/// 为真时可信——per-user Key / 会话 / OAuth / 匿名都**不是**集群成员，
/// 其携带的 `via_principal` 一律丢弃（防伪造提权：read_only 持钥者在 body
/// 塞 `{"via_principal":{"roles":["super_admin"]}}` 一行 JSON 即全线旁路
/// RBAC）。集群转发端（GrpcNodeClient::send_dsqp）本就携带全局 Key
/// （`Authorization: Bearer <PKS_SERVER_API_KEY>`），真实转发链路不受影响。
///
/// 必须在 body collect **之前**调用（`req.into_body()` 会 move 掉 headers）。
pub fn is_cluster_key_auth<B>(req: &Request<B>, api_key: &Option<String>) -> bool {
    if let Some(bearer) = bearer_value(req) {
        let global_matched: bool = match api_key {
            Some(k) => bearer.as_bytes().ct_eq(k.as_bytes()).into(),
            None => false,
        };
        if global_matched {
            return true;
        }
        // per-user Key / 垃圾 Bearer：不是集群身份，继续按 dev 语义兜底判定
    }
    is_pure_dev_mode(api_key)
}

/// 会话头 → 实时刷新后的 Principal（plan31 2.1）。
///
/// SessionStore 存的是签发时快照；roles/enabled 每请求从 UserRegistry
/// 重读（epoch 懒重载），实现"改角色/禁用/删用户即时生效"。
/// 主体不在 `__pks_users` 目录（如 SM9 签发）→ 保留原 Principal
/// （其吊销/禁用由签发面与 invalidate_all_for 负责）。
pub fn session_principal(
    store: &crate::auth::session::SessionStore,
    session_id: &str,
) -> Option<crate::auth::Principal> {
    let mut p = store.get(session_id)?;
    match crate::auth::user_registry::global().find_user(&p.id) {
        Some(entry) => {
            if !entry.enabled {
                return None;
            }
            p.roles = entry.roles;
            p.tenant_id = if entry.tenant_id.is_empty() {
                None
            } else {
                Some(entry.tenant_id)
            };
            Some(p)
        }
        None => Some(p),
    }
}

/// 提取 Bearer 凭证值（`Bearer <key>` 或裸 key，向后兼容同 check_auth）。
fn bearer_value<B>(req: &Request<B>) -> Option<String> {
    let h = req.headers().get("authorization")?.to_str().ok()?;
    if h.len() >= 7 && h[..7].eq_ignore_ascii_case("Bearer ") {
        Some(h[7..].to_string())
    } else {
        Some(h.to_string())
    }
}

/// 入口门的 per-user API Key 扩展（plan31 2.1）。
///
/// check_auth 不中时再试 per-user Key（UserRegistry::verify_api_key：
/// enabled=false / 已吊销 / 过期均不通过）。协议端点（/dsqp、/sql、/mcp）
/// 的统一门用它放行受限用户；admin /api/* 面不用本函数（管理面仍只认
/// 全局 Key + B 类 admin 门——RBAC 求值消费是 plan §7 债务）。
pub fn auth_pass_with_user_keys<B>(req: &Request<B>, api_key: &Option<String>) -> bool {
    if check_auth(req, api_key) {
        return true;
    }
    // 会话头（plan31 2.1 浏览器登录态）：dashboard 登录后只发 X-PKS-Session
    // 不发 Bearer——门不认 session 则登录态的 /dsqp、/sql 全 401（浏览器
    // 实测揭出）。session_principal 实时刷新 roles/enabled，禁用/吊销即时拒。
    if let Some(sid) = req
        .headers()
        .get("x-pks-session")
        .and_then(|v| v.to_str().ok())
        && let Some(store) = crate::mcp::admin::sessions::try_global_sessions()
        && session_principal(&store, sid).is_some()
    {
        return true;
    }
    bearer_value(req)
        .map(|b| {
            crate::auth::user_registry::global()
                .verify_api_key(&b)
                .is_some()
        })
        .unwrap_or(false)
}

/// plan24 P0b：JWT/OAuth 认证面（`auth-oauth` feature 门控；关 = 编译不存在）。
///
/// 从请求提取 Bearer 凭证，交由 JwtAuthHook 插件（pks-engine hooks/adapters/，
/// HookRegistry 已装实例）验签 + `__pks_identity_map` 映射。**插件优先**：
/// 本函数不含任何 JWT 语义——只把凭证递给插件；钩子未装/未配 JWKS/凭证
/// 非 JWT 形态 → None = oauth 面不存在，调用方走既有 SM9/APIKey 链。
///
/// 返回：
/// - `Some(Ok(principal))` —— JWT 验证通过，调用方 scope 进 task-local。
/// - `Some(Err(_))` —— JWT 形态凭证但验证失败（fail-closed：调用方必须回
///   401，不得回落全局 Key 兜底——否则无效 token 提权）。
#[cfg(feature = "auth-oauth")]
pub fn authenticate_oauth<B>(req: &Request<B>) -> Option<Result<crate::auth::Principal, String>> {
    let credential = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())?
        .to_string();
    match pks_engine::hooks::adapters::JwtAuthHook::new().authenticate_credential(&credential) {
        Some(Ok(p)) => Some(Ok(p)),
        Some(Err(e)) => Some(Err(e.to_string())),
        None => None,
    }
}

/// B 类（安全类）配置热调的管理员门决策（plan26 1.4）。
///
/// 凭证体系：`PKS_SERVER_API_KEY`（普通 API Key，持有者 ≡ super_admin）之外
/// 新增 `PKS_SERVER_ADMIN_API_KEY`（管理员凭证，经 `X-Admin-Key` 头呈现）。
///
/// 策略（对齐 check_auth 的 dev/prod 语义，prod 方向 fail-closed）：
/// - admin key 已配置 → 必须携带匹配的 `X-Admin-Key`（常量时间比较）
/// - admin key 未配置但普通 API key 已配置（生产形态）→ 拒绝 B 类热调：
///   避免单把 API Key 同时解锁普通操作与安全类变更
/// - 两者都未配置（本地开发）→ 放行（调用方负责 warn 提示）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminGateDecision {
    /// 管理员凭证匹配，放行
    Allow,
    /// 双 key 未配置的开发模式放行（调用方应 warn）
    DevAllowed,
    /// 拒绝（含原因，直接透传给客户端）
    Deny(&'static str),
}

/// 判定 B 类操作是否放行。
pub fn admin_gate<B>(req: &Request<B>) -> AdminGateDecision {
    let provided = req
        .headers()
        .get("x-admin-key")
        .and_then(|v| v.to_str().ok());
    admin_gate_from_header(provided)
}

/// admin_gate 的核心判定（不依赖 Request 类型，供集成测试直接验证三态逻辑）。
pub fn admin_gate_from_header(provided: Option<&str>) -> AdminGateDecision {
    let expected = match std::env::var("PKS_SERVER_ADMIN_API_KEY") {
        Ok(k) => k,
        Err(_) => {
            return if std::env::var("PKS_SERVER_API_KEY").is_ok() {
                AdminGateDecision::Deny(
                    "B-class (security) config changes require PKS_SERVER_ADMIN_API_KEY \
                     to be configured and an X-Admin-Key header (fail-closed)",
                )
            } else {
                AdminGateDecision::DevAllowed
            };
        }
    };
    let provided = provided.unwrap_or("");
    if provided.as_bytes().ct_eq(expected.as_bytes()).into() {
        AdminGateDecision::Allow
    } else {
        AdminGateDecision::Deny("X-Admin-Key missing or mismatched")
    }
}

/// 请求的认证方式分类（供 SM9 / API Key 双轨分发用）。
///
/// `classify_auth` 只看 Authorization scheme 决定走哪条路径，**不做验签**——
/// SM9 验签需读 body（签名覆盖 body），留到中间件在读 body 后做。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// `Authorization: Bearer ...`（API Key 路径，原 check_auth 逻辑）
    ApiKey,
    /// `Authorization: SM9 id=...`（SM9 用户认证路径，走中间件）
    Sm9,
    /// 无 Authorization 头（交由 check_auth 决定 401 或放行）
    None,
}

/// 按 Authorization 头的 scheme 分类请求。
///
/// - `SM9 ...` → `Sm9`
/// - 非空且非 SM9（如 `Bearer ...`）→ `ApiKey`
/// - 空 → `None`
pub fn classify_auth<B>(req: &Request<B>) -> AuthMethod {
    let auth_header = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth_header.is_empty() {
        return AuthMethod::None;
    }
    // crypto-gm 关闭时无 SM9 认证，所有非空头一律按 ApiKey 处理。
    #[cfg(feature = "crypto-gm")]
    {
        if crate::auth::sm9_auth::is_sm9_authorization(auth_header) {
            AuthMethod::Sm9
        } else {
            AuthMethod::ApiKey
        }
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        let _ = auth_header;
        AuthMethod::ApiKey
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper::{Method, Request};

    #[test]
    fn test_check_auth_with_valid_key() {
        let api_key = Some("test-key-123".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "Bearer test-key-123")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(check_auth(&req, &api_key));
    }

    #[test]
    fn test_cors_allowed_origins_parsing() {
        let origins = cors_allowed_origins();
        assert!(origins.is_none());
    }

    // ── P1-X3：Bearer 兜底超管收窄（codeview 2026-09-27）────────────────

    fn bearer_req(value: &str) -> Request<Full<Bytes>> {
        Request::builder()
            .method(Method::POST)
            .uri("/dsqp")
            .header("authorization", format!("Bearer {value}"))
            .body(Full::new(Bytes::new()))
            .unwrap()
    }

    /// 配置了全局 Key：Bearer 匹配 → 超管（既有语义保留）；
    /// Bearer 不匹配 → anonymous（不兜底超管，与注册表状态无关，确定性断言）。
    #[test]
    fn p1x3_global_key_match_required_for_super_admin() {
        let api_key = Some("global-secret".to_string());
        let (p, src) = resolve_principal(&bearer_req("global-secret"), &api_key);
        let p = p.expect("全局 Key 匹配应得超管");
        assert!(p.is_super_admin());
        assert_eq!(src, "api_key");

        let (p, src) = resolve_principal(&bearer_req("garbage"), &api_key);
        assert!(p.is_none(), "垃圾 Bearer 不得提权超管（P1-X3）");
        assert_eq!(src, "anonymous");
    }

    /// 只配 per-user Key（无全局 Key）：垃圾 Bearer → anonymous（P1-X3 核心
    /// 攻击面：修复前 = 超管）；合法 per-user Key → 受限 Principal。
    /// #[serial]：attach_storage + reload 进程级全局 user registry（同
    /// admin::auth::login_roundtrip 的串行约定）。
    #[test]
    #[serial_test::serial]
    fn p1x3_garbage_bearer_not_super_admin_with_per_user_keys() {
        use crate::auth::user_registry;
        let db = crate::engine::PksDb::open_memory().expect("db");
        user_registry::ensure_user_tables(db.storage().as_ref(), &db.entity_graph())
            .expect("ensure");
        user_registry::write_user_row(
            db.storage().as_ref(),
            &user_registry::UserEntry {
                user_id: "p1x3-bob".into(),
                kind: "user".into(),
                roles: vec!["read_only".into()],
                enabled: true,
                tenant_id: String::new(),
                created_at: 0,
            },
        )
        .expect("write user");
        let (_cred_id, user_key) =
            user_registry::create_api_key_credential(db.storage().as_ref(), "p1x3-bob", 0)
                .expect("cred");
        let reg = user_registry::global();
        reg.attach_storage(db.storage());
        reg.reload_from_storage().expect("reload");

        // 攻击面：无全局 Key 时 `Bearer garbage` 修复前 = 超管
        let (p, src) = resolve_principal(&bearer_req("garbage"), &None);
        assert!(p.is_none(), "只配 per-user Key 时垃圾 Bearer 不得为超管（P1-X3）");
        assert_eq!(src, "anonymous");

        // 合法 per-user Key 正常解析（不受收窄影响）
        let (p, src) = resolve_principal(&bearer_req(&user_key), &None);
        let p = p.expect("per-user Key 应解析出受限主体");
        assert_eq!(p.id, "p1x3-bob");
        assert!(!p.is_super_admin());
        assert_eq!(src, "api_key");
    }

    // ── P0-A：via_principal 信任边界（codeview 2026-09-29）──────────────

    /// is_cluster_key_auth 矩阵：全局 Key 匹配=集群成员；per-user Key/垃圾
    /// Bearer=不是；纯 dev（无 Key + 空注册表）=成员（dev 转发语义保留）。
    #[test]
    #[serial_test::serial]
    fn p0a_cluster_key_auth_matrix() {
        use crate::auth::user_registry;

        // 全局 Key 配置：匹配 → 集群成员；不匹配 → 不是
        let api_key = Some("global-secret".to_string());
        assert!(is_cluster_key_auth(&bearer_req("global-secret"), &api_key));
        assert!(!is_cluster_key_auth(&bearer_req("garbage"), &api_key));

        // 纯 dev（无 Key + 空注册表）→ 集群成员（attach 干净空库刷新进程注册表）
        let dev_db = crate::engine::PksDb::open_memory().expect("db");
        let reg = user_registry::global();
        reg.attach_storage(dev_db.storage());
        reg.reload_from_storage().expect("reload");
        assert!(
            is_cluster_key_auth(&bearer_req(""), &None),
            "纯 dev 应视为集群成员（本地转发语义保留）"
        );

        // per-user Key（无全局 Key + 注册表非空）→ 不是集群成员（P0-A 核心）
        user_registry::ensure_user_tables(dev_db.storage().as_ref(), &dev_db.entity_graph())
            .expect("ensure");
        user_registry::write_user_row(
            dev_db.storage().as_ref(),
            &user_registry::UserEntry {
                user_id: "p0a-carol".into(),
                kind: "user".into(),
                roles: vec!["read_only".into()],
                enabled: true,
                tenant_id: String::new(),
                created_at: 0,
            },
        )
        .expect("write user");
        let _ =
            user_registry::create_api_key_credential(dev_db.storage().as_ref(), "p0a-carol", 0)
                .expect("cred");
        reg.reload_from_storage().expect("reload");
        assert!(
            !is_cluster_key_auth(&bearer_req("anything"), &None),
            "per-user Key 不是集群成员，其 via_principal 不得被信任（P0-A 核心）"
        );
    }

    // ── Round 5: 认证边界测试 ──────────────────────────────────────────

    #[test]
    fn test_auth_empty_bearer_token_rejected() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "Bearer ")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(!check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_bearer_with_extra_whitespace_rejected() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "Bearer  secret-key")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(!check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_bare_key_without_bearer_prefix_accepted() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "secret-key")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_wrong_bare_key_rejected() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "wrong-key")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(!check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_case_sensitive_bearer_prefix() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "bearer secret-key")
            .body(Full::new(Bytes::new()))
            .unwrap();
        // RFC 6750: Bearer scheme 大小写不敏感，"bearer" 前缀应等效通过
        assert!(check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_very_long_wrong_key_rejected() {
        let api_key = Some("short-key".to_string());
        let long_key = "x".repeat(10000);
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", &format!("Bearer {}", long_key))
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(!check_auth(&req, &api_key));
    }

    #[test]
    fn test_auth_no_key_dev_mode_allows_all() {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("authorization", "anything")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(check_auth(&req, &None));
    }

    #[test]
    fn test_auth_no_header_when_key_required() {
        let api_key = Some("secret-key".to_string());
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(!check_auth(&req, &api_key));
    }
}
