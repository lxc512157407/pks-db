//! plan31 轮 2.1 用户与角色管理集成测试（HTTP 全链路）
//!
//! 覆盖 curl 手工验证清单的核心场景（不起真 TCP——直调 handle_request，
//! `mcp_http_core_tests` 同款模式）：
//! 1. 建用户 → 发 per-user API Key → /dsqp 写按角色放行/拒绝（RBAC 消费）
//! 2. 改角色即时生效（epoch 懒重载）；禁用即时失效；anonymous fail-closed
//! 3. 密码 login → X-PKS-Session 走 /dsqp；logout 后 session 即死
//! 4. 凭证吊销：revoke 后 per-user key 立即失效
//! 5. GET /api/users 永不回 key_hash/明文（脱敏回归）
//! 6. 外部 DSQP 不能 query 系统表（SYSTEM_TABLES 白名单结构性安全回归）
//! 7. login 未知用户 401 统一（等时防枚举的 HTTP 面行为）
//!
//! 全局量注意：UserRegistry 与 GLOBAL_SESSIONS 是进程级单例——本文件测试
//! 必须串行执行（--test-threads=1）；每个测试 attach 新 db 后显式
//! reload_from_storage（epoch 未变时懒重载不会自动扫新 storage）。

#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use pks_db::engine::PksDb;
use pks_db::entity::field::FieldDef;
use pks_db::entity::EntityDef;
use pks_db::entity::FieldType;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;

// ============================================================================
// 辅助
// ============================================================================

/// 进程级全局 SessionStore 只 set 一次（OnceLock 语义，重复 set 静默忽略）。
fn ensure_global_sessions() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let store = Arc::new(pks_db::auth::session::SessionStore::new(3600, 1000));
        pks_db::mcp::admin::sessions::set_global_sessions(store);
    });
}

/// 建库 + 业务表 + 三系统表 + 全局会话注册 + registry 挂载（显式重载）。
async fn setup() -> (Arc<McpServer>, TempDir) {
    ensure_global_sessions();
    let temp = TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    // 业务表（普通用户表，非系统表；EntityDef 直建——mcp_boundary_tests 同款）
    db.create_table(EntityDef {
        table_name: "t1".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
    let server = Arc::new(McpServer::new(db));
    // 用户目录系统表 + 全局 registry 挂载（attach 后显式重扫——多测试共享
    // 全局单例，epoch 未变时懒重载不会自动切到新 storage）
    pks_db::auth::user_registry::ensure_user_tables(server.db().storage().as_ref(), &server.db().entity_graph()).unwrap();
    let reg = pks_db::auth::user_registry::global();
    reg.attach_storage(server.db().storage());
    reg.reload_from_storage().unwrap();
    (server, temp)
}

async fn call(
    server: &Arc<McpServer>,
    method: Method,
    path: &str,
    body: Option<&str>,
    headers: Vec<(&str, &str)>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(k, v);
    }
    let req = if let Some(s) = body {
        b.header("Content-Type", "application/json")
            .body(Full::new(Bytes::from(s.to_string())))
            .unwrap()
    } else {
        b.body(Full::new(Bytes::new())).unwrap()
    };
    let sessions = Arc::new(SessionManager::new());
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
    let auth_sessions = pks_db::mcp::admin::sessions::try_global_sessions().unwrap();
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

    let resp = pks_db::mcp::http::handle_request(
        req,
        server,
        &sessions,
        &None, // dev 模式（无全局 API Key）
        &limiter,
        "127.0.0.1",
        &auth_sessions,
        &sm9_auth,
    )
    .await
    .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v =
        serde_json::from_slice(&bytes).unwrap_or(json!({"_raw": String::from_utf8_lossy(&bytes)}));
    (status, v)
}

/// 建用户 + 发 api_key（管理面直调写原语——单节点 Local 路径同款落表）。
fn create_user_with_key(
    db: &Arc<PksDb>,
    user_id: &str,
    roles: &[&str],
) -> (String, String) {
    write_user(db, user_id, roles, true);
    let (cred_id, plaintext) =
        pks_db::auth::user_registry::create_api_key_credential(db.storage().as_ref(), user_id, 0).unwrap();
    (cred_id, plaintext)
}

fn write_user(db: &Arc<PksDb>, user_id: &str, roles: &[&str], enabled: bool) {
    pks_db::auth::user_registry::write_user_row(
        db.storage().as_ref(),
        &pks_db::auth::user_registry::UserEntry {
            user_id: user_id.into(),
            kind: "user".into(),
            roles: roles.iter().map(|s| s.to_string()).collect(),
            enabled,
            tenant_id: String::new(),
            created_at: 0,
        },
    )
    .unwrap();
}

/// DSQP insert 是否被放行（success=true）或拒绝。
async fn insert_allowed(server: &Arc<McpServer>, headers: Vec<(&str, &str)>) -> bool {
    let body = json!({
        "operation": "insert",
        "table": "t1",
        "data": { "id": 1, "name": "x" }
    })
    .to_string();
    let (status, v) = call(server, Method::POST, "/dsqp", Some(&body), headers).await;
    // DSQP 响应形态：{"status":"success",...}（顶层 status 字段）
    status == StatusCode::OK && v.get("status").and_then(|s| s.as_str()) == Some("success")
}

// ============================================================================
// 1. per-user API Key 的 RBAC 消费 + 即时生效
// ============================================================================

#[tokio::test]
async fn user_api_key_rbac_and_immediate_effect() {
    let (server, _t) = setup().await;
    let (_cred, key) = create_user_with_key(server.db(), "alice", &["read_write"]);

    // read_write 角色：insert 放行
    assert!(
        insert_allowed(&server, vec![("Authorization", &format!("Bearer {}", key))]).await,
        "read_write user key should allow insert"
    );

    // 改角色 read_only：下一次请求即时拒绝（epoch 懒重载）
    write_user(server.db(), "alice", &["read_only"], true);
    assert!(
        !insert_allowed(&server, vec![("Authorization", &format!("Bearer {}", key))]).await,
        "read_only user key must reject insert immediately"
    );

    // 禁用：认证直接拒绝
    write_user(server.db(), "alice", &["read_write"], false);
    assert!(
        !insert_allowed(&server, vec![("Authorization", &format!("Bearer {}", key))]).await,
        "disabled user key must fail auth"
    );

    // anonymous 回归：无凭证 fail-closed
    assert!(
        !insert_allowed(&server, vec![]).await,
        "anonymous must be rejected (fail-closed)"
    );
}

// ============================================================================
// 2. 密码 login → session 全链路 + logout
// ============================================================================

#[tokio::test]
async fn login_session_lifecycle_and_logout() {
    let (server, _t) = setup().await;
    create_user_with_key(server.db(), "bob", &["read_write"]);
    pks_db::auth::user_registry::create_password_credential(server.db().storage().as_ref(), "bob", "pw-12345678", 0)
        .unwrap();

    // login 成功 → token
    let (status, body) = call(
        &server,
        Method::POST,
        "/api/auth/login",
        Some(r#"{"user_id":"bob","password":"pw-12345678"}"#),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login should succeed: {:?}", body);
    let token = body["data"]["token"].as_str().unwrap().to_string();
    let hdr = ("X-PKS-Session", token.as_str());

    // session 头走 /dsqp：insert 放行；session 身份改角色即时生效
    assert!(insert_allowed(&server, vec![hdr]).await, "session should carry read_write");
    write_user(server.db(), "bob", &["read_only"], true);
    let body = json!({
        "operation": "insert",
        "table": "t1",
        "data": { "id": 2, "name": "y" }
    })
    .to_string();
    let (status, v) = call(&server, Method::POST, "/dsqp", Some(&body), vec![hdr]).await;
    assert!(
        status != StatusCode::OK || v.get("status").and_then(|s| s.as_str()) != Some("success"),
        "session roles must take effect immediately after change"
    );

    // 错密码 → 401 统一
    let (status, _) = call(
        &server,
        Method::POST,
        "/api/auth/login",
        Some(r#"{"user_id":"bob","password":"wrong-pw"}"#),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ============================================================================
// 3. me + logout → session 即死
// ============================================================================

#[tokio::test]
async fn me_and_logout_kills_session() {
    let (server, _t) = setup().await;
    create_user_with_key(server.db(), "carol", &["read_write"]);
    pks_db::auth::user_registry::create_password_credential(server.db().storage().as_ref(), "carol", "pw-12345678", 0)
        .unwrap();

    let (_, body) = call(
        &server,
        Method::POST,
        "/api/auth/login",
        Some(r#"{"user_id":"carol","password":"pw-12345678"}"#),
        vec![],
    )
    .await;
    let token = body["data"]["token"].as_str().unwrap().to_string();
    let hdr = ("X-PKS-Session", token.as_str());

    // me：session 身份
    let (status, body) = call(&server, Method::GET, "/api/auth/me", None, vec![hdr]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["authenticated"], true);
    assert_eq!(body["data"]["principal"]["id"], "carol");

    // logout → session 即死
    let (status, _) = call(&server, Method::POST, "/api/auth/logout", None, vec![hdr]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !insert_allowed(&server, vec![hdr]).await,
        "session must be dead after logout"
    );
}

// ============================================================================
// 4. 凭证吊销：revoke 后 per-user key 立即失效
// ============================================================================

#[tokio::test]
async fn credential_revocation_kills_key() {
    let (server, _t) = setup().await;
    let (cred_id, key) = create_user_with_key(server.db(), "dave", &["read_write"]);
    assert!(insert_allowed(&server, vec![("Authorization", &format!("Bearer {}", key))]).await);

    pks_db::auth::user_registry::delete_credential_row(server.db().storage().as_ref(), &cred_id).unwrap();
    assert!(
        !insert_allowed(&server, vec![("Authorization", &format!("Bearer {}", key))]).await,
        "revoked credential must fail immediately"
    );
}

// ============================================================================
// 5. GET /api/users 不回 key_hash / 明文
// ============================================================================

#[tokio::test]
async fn users_listing_never_exposes_hashes() {
    let (server, _t) = setup().await;
    let (_c, key) = create_user_with_key(server.db(), "erin", &["read_only"]);

    let (status, body) = call(&server, Method::GET, "/api/users", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let text = body.to_string();
    assert!(!text.contains("key_hash"), "key_hash must never appear: {}", text);
    assert!(!text.contains(&key), "plaintext key must never appear");
}

// ============================================================================
// 6. 外部 DSQP 不能访问系统表（结构性安全回归）
// ============================================================================

#[tokio::test]
async fn dsqp_cannot_access_system_tables() {
    let (server, _t) = setup().await;
    // 写入至少一行数据（确认"拒绝"不是因为空表）
    create_user_with_key(server.db(), "frank", &["read_only"]);
    for table in ["__pks_users", "__pks_credentials", "__pks_roles"] {
        for op in ["query", "insert"] {
            let body = json!({ "operation": op, "table": table, "data": { "id": 1 } }).to_string();
            let (status, v) = call(&server, Method::POST, "/dsqp", Some(&body), vec![]).await;
            let rejected = status != StatusCode::OK
                || v.get("status").and_then(|s| s.as_str()) != Some("success");
            assert!(rejected, "external {} on {} must be rejected", op, table);
        }
    }
}

// ============================================================================
// 7. login 未知用户 → 401（HTTP 面）
// ============================================================================

#[tokio::test]
async fn login_unknown_user_401() {
    let (server, _t) = setup().await;
    let (status, body) = call(
        &server,
        Method::POST,
        "/api/auth/login",
        Some(r#"{"user_id":"ghost","password":"whatever-1"}"#),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "invalid credentials");
}
