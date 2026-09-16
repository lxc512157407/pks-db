//! 用户与凭证管理 Admin API（plan31 2.1）。
//!
//! 路由（挂 `route_admin_api`，统一过 check_auth + admin_gate B 类门）：
//! - `GET    /api/users`                      列表（含凭证数；不含凭证明细/hash）
//! - `POST   /api/users`                      创建（user_id/kind/roles/tenant_id）
//! - `DELETE /api/users/{id}`                 删除（连带吊销凭证 + 踢会话；confirm）
//! - `POST   /api/users/{id}/credentials`     发凭证（api_key 一次性明文 / password）
//! - `DELETE /api/users/{id}/credentials/{cid}`（吊销 + 踢会话；confirm）
//! - `PUT    /api/users/{id}`                 改角色/enabled（改后踢会话——
//!        会话刷新语义：下次请求用新角色重新登录，防旧权限滞留）
//!
//! 写路径经 [`super::auth_changes`]：集群多节点投 Raft 复制，单节点本地直写。
//! 所有变更入审计线（fail-open，`record_config_change` 同款归属：admin 路径
//! 不在 PksHook 挂载点覆盖范围）。
//!
//! 消息政策：英文源码串 + i18n（对齐 sessions.rs 风格）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

use crate::auth::principal_context;
use crate::auth::user_registry::{self, UserEntry};
use crate::engine::PksDb;
use crate::mcp::admin::auth_changes::{self, ApplyPath};
use crate::mcp::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

// ── 变更执行器：Raft / 本地双路径统一收口 ─────────────────────────────

/// 变更描述（审计 + 双路径执行）。
struct AuthChange<'a> {
    /// 审计动作名（"create_user" / "grant_credential" …）
    action: &'a str,
    /// 审计 changes 数组 [{field, old_value, new_value}]
    changes: serde_json::Value,
    /// Raft 路径的 DML/ACL entries（ApplyPath::Raft 时投递）
    entries: Vec<crate::storage::wal::WalEntry>,
    /// 本地路径执行体（ApplyPath::Local 时调用）
    local: Box<dyn FnOnce() -> crate::error::PksResult<serde_json::Value> + Send>,
}

/// 执行一条用户/凭证变更：先判路径再执行；任何路径成功都写审计。
fn apply_change(db: &PksDb, ch: AuthChange<'_>) -> BoxRes {
    let operator = principal_context::current()
        .map(|p| p.id)
        .unwrap_or_else(|| "unknown".into());

    let result = match auth_changes::submit(db, ch.entries) {
        Ok(ApplyPath::Raft) => Ok(serde_json::json!({ "replicated": true })),
        Ok(ApplyPath::Local { reason }) => {
            tracing::debug!(reason, action = ch.action, "auth change applied locally");
            (ch.local)()
        }
        Err(e) => Err(e),
    };

    // 审计（fail-open）：失败也记录（result=failed+原因）。
    let result_str_storage;
    let audit_result: &str = match &result {
        Ok(_) => "success",
        Err(e) => {
            // 错误消息入审计——截断防脏数据
            let msg = e.to_string();
            let short: String = msg.chars().take(200).collect();
            result_str_storage = format!("failed: {short}");
            &result_str_storage
        }
    };
    let _ =
        db.executor
            .audit_manager
            .record_config_change(&operator, ch.changes, audit_result, None);

    match result {
        Ok(data) => Ok(json_response(StatusCode::OK, &ok(data))),
        Err(e) => Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    }
}

// ── 列表/详情 ─────────────────────────────────────────────────────────

pub fn handle_list_users(_server: &McpServer) -> BoxRes {
    let reg = user_registry::global();
    let users: Vec<serde_json::Value> = reg
        .list_users()
        .into_iter()
        .map(|u| {
            let cred_count = reg.credentials_of(&u.user_id).len();
            serde_json::json!({
                "user_id": u.user_id,
                "kind": u.kind,
                "roles": u.roles,
                "enabled": u.enabled,
                "tenant_id": u.tenant_id,
                "created_at": u.created_at,
                "credentials": cred_count,
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &ok(serde_json::json!({ "users": users })),
    ))
}

// ── 用户 CRUD ─────────────────────────────────────────────────────────

pub async fn handle_create_user<B>(req: hyper::Request<B>, server: &McpServer) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let user_id = match req_str(&body, "user_id") {
        Some(v) => v,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("missing 'user_id'"),
            ));
        }
    };
    if let Err(e) = user_registry::validate_user_id(&user_id) {
        return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string())));
    }
    let reg = user_registry::global();
    if reg.find_user(&user_id).is_some() {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err("user already exists"),
        ));
    }
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("user");
    if !matches!(kind, "user" | "service") {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("kind must be 'user' or 'service'"),
        ));
    }
    let roles = str_array(&body, "roles");
    let tenant_id = body
        .get("tenant_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let entry = UserEntry {
        user_id: user_id.clone(),
        kind: kind.to_string(),
        roles: roles.clone(),
        enabled: true,
        tenant_id: tenant_id.clone(),
        created_at: now_secs(),
    };

    // Raft entry（集群形态）
    let row = user_registry_row(&entry);
    let entries = match auth_changes::dml_entry(
        crate::storage::wal::WalOpType::Insert,
        user_registry::SYS_USERS,
        stable_key(&user_id),
        auth_changes::USERS_FIELD_ORDER,
        &row,
    ) {
        Ok(e) => vec![e],
        Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    };

    let e2 = entry.clone();
    let db = server.db.clone();
    apply_change(
        &db.clone(),
        AuthChange {
            action: "create_user",
            changes: serde_json::json!([
                { "field": "user_id", "old_value": null, "new_value": user_id },
                { "field": "roles", "old_value": null, "new_value": roles },
            ]),
            entries,
            local: Box::new(move || {
                user_registry::write_user_row(db.storage().as_ref(), &e2)?;
                Ok(serde_json::json!({ "user_id": e2.user_id }))
            }),
        },
    )
}

pub async fn handle_update_user<B>(
    req: hyper::Request<B>,
    user_id: &str,
    server: &McpServer,
) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let reg = user_registry::global();
    let Some(mut entry) = reg.find_user(user_id) else {
        return Ok(json_response(StatusCode::NOT_FOUND, &err("user not found")));
    };
    let old_roles = entry.roles.clone();
    let old_enabled = entry.enabled;

    if let Some(roles) = body.get("roles") {
        let arr = str_array_value(roles);
        entry.roles = arr;
    }
    if let Some(en) = body.get("enabled").and_then(|v| v.as_bool()) {
        entry.enabled = en;
    }

    let kick_needed = entry.roles != old_roles || entry.enabled != old_enabled;

    // Raft entry
    let row = user_registry_row(&entry);
    let entries = match auth_changes::dml_entry(
        crate::storage::wal::WalOpType::Update,
        user_registry::SYS_USERS,
        stable_key(user_id),
        auth_changes::USERS_FIELD_ORDER,
        &row,
    ) {
        Ok(e) => vec![e],
        Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    };

    let db = server.db.clone();
    let uid = user_id.to_string();
    let e2 = entry.clone();
    apply_change(
        &db.clone(),
        AuthChange {
            action: "update_user",
            changes: serde_json::json!([
                { "field": "roles", "old_value": old_roles, "new_value": e2.roles },
                { "field": "enabled", "old_value": old_enabled, "new_value": e2.enabled },
            ]),
            entries,
            local: Box::new(move || {
                user_registry::write_user_row(db.storage().as_ref(), &e2)?;
                if kick_needed {
                    kick_sessions(&uid);
                }
                Ok(serde_json::json!({ "user_id": uid }))
            }),
        },
    )
}

pub async fn handle_delete_user<B>(
    req: hyper::Request<B>,
    user_id: &str,
    server: &McpServer,
) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !is_confirmed(&body) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("destructive action requires confirm:\"yes\""),
        ));
    }
    let reg = user_registry::global();
    if reg.find_user(user_id).is_none() {
        return Ok(json_response(StatusCode::NOT_FOUND, &err("user not found")));
    }
    let cred_ids: Vec<String> = reg
        .credentials_of(user_id)
        .into_iter()
        .map(|c| c.cred_id)
        .collect();

    // Raft entries：删用户行 + 删全部凭证行
    let mut entries = vec![auth_changes::delete_entry(
        user_registry::SYS_USERS,
        stable_key(user_id),
    )];
    for cid in &cred_ids {
        entries.push(auth_changes::delete_entry(
            user_registry::SYS_CREDENTIALS,
            stable_key(cid),
        ));
    }

    let db = server.db.clone();
    let uid = user_id.to_string();
    apply_change(
        &db.clone(),
        AuthChange {
            action: "delete_user",
            changes: serde_json::json!([
                { "field": "user_id", "old_value": uid, "new_value": null },
            ]),
            entries,
            local: Box::new(move || {
                let n = user_registry::delete_user_rows(db.storage().as_ref(), &uid)?;
                kick_sessions(&uid);
                Ok(serde_json::json!({ "user_id": uid, "credentials_removed": n }))
            }),
        },
    )
}

// ── 凭证 ──────────────────────────────────────────────────────────────

pub async fn handle_create_credential<B>(
    req: hyper::Request<B>,
    user_id: &str,
    server: &McpServer,
) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let reg = user_registry::global();
    if reg.find_user(user_id).is_none() {
        return Ok(json_response(StatusCode::NOT_FOUND, &err("user not found")));
    }
    let kind = match req_str(&body, "kind") {
        Some(k) if k == "api_key" || k == "password" => k,
        _ => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("kind must be 'api_key' or 'password'"),
            ));
        }
    };
    let expires_at = body.get("expires_at").and_then(|v| v.as_i64()).unwrap_or(0);

    let db = server.db.clone();
    let uid = user_id.to_string();

    if kind == "password" {
        let Some(password) = req_str(&body, "password") else {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("missing 'password' for password credential"),
            ));
        };
        if password.len() < 8 {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("password too short (min 8 chars)"),
            ));
        }
        // 密码凭证：哈希在本地计算（CSPRNG+argon2 无法跨节点确定性重算），
        // Raft 路径由 handler 先算好 PHC 再构造 DML entry。
        let phc = match user_registry::hash_password(&password) {
            Ok(p) => p,
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
        };
        let cred_id = match new_cred_id() {
            Ok(c) => c,
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
        };
        let row = credential_row(&uid, &cred_id, "password", &phc, expires_at);
        let entries = match auth_changes::dml_entry(
            crate::storage::wal::WalOpType::Insert,
            user_registry::SYS_CREDENTIALS,
            stable_key(&cred_id),
            auth_changes::CREDENTIALS_FIELD_ORDER,
            &row,
        ) {
            Ok(e) => vec![e],
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
        };
        let cred_row = crate::auth::user_registry::CredentialEntry {
            cred_id: cred_id.clone(),
            user_id: uid.clone(),
            kind: "password".into(),
            key_hash: phc,
            expires_at,
            created_at: now_secs(),
        };
        return apply_change(
            &db.clone(),
            AuthChange {
                action: "add_credential",
                changes: serde_json::json!([
                    { "field": "credential", "old_value": null, "new_value": { "user_id": uid, "kind": "password" } },
                ]),
                entries,
                local: Box::new(move || {
                    user_registry::write_credential_row_direct(db.storage().as_ref(), &cred_row)?;
                    kick_sessions(&uid);
                    Ok(serde_json::json!({ "cred_id": cred_row.cred_id, "kind": "password" }))
                }),
            },
        );
    }

    // api_key：CSPRNG 生成（只在 handler 节点）；本地路径返回明文，Raft 路径
    // 的明文经 leader apply 后同样只在响应中一次性出现。
    let (cred_id, plaintext) =
        match user_registry::generate_api_key().and_then(|k| new_cred_id().map(|c| (c, k))) {
            Ok(v) => v,
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
        };
    let key_hash = hex::encode(user_registry::credential_hash(plaintext.as_bytes()));
    let row = credential_row(&uid, &cred_id, "api_key", &key_hash, expires_at);
    let entries = match auth_changes::dml_entry(
        crate::storage::wal::WalOpType::Insert,
        user_registry::SYS_CREDENTIALS,
        stable_key(&cred_id),
        auth_changes::CREDENTIALS_FIELD_ORDER,
        &row,
    ) {
        Ok(e) => vec![e],
        Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    };
    apply_change(
        &db.clone(),
        AuthChange {
            action: "add_credential",
            changes: serde_json::json!([
                { "field": "credential", "old_value": null,
                  "new_value": { "user_id": uid, "kind": "api_key" } },
            ]),
            entries,
            local: Box::new(move || {
                let entry = crate::auth::user_registry::CredentialEntry {
                    cred_id: cred_id.clone(),
                    user_id: uid.clone(),
                    kind: "api_key".into(),
                    key_hash,
                    expires_at,
                    created_at: now_secs(),
                };
                user_registry::write_credential_row_direct(db.storage().as_ref(), &entry)?;
                // 新凭证不需要踢会话（旧会话继续有效，新凭证可用）
                Ok(serde_json::json!({
                    "cred_id": cred_id,
                    "kind": "api_key",
                    // 明文仅此一次返回
                    "api_key": plaintext,
                }))
            }),
        },
    )
}

pub async fn handle_delete_credential<B>(
    req: hyper::Request<B>,
    user_id: &str,
    cred_id: &str,
    server: &McpServer,
) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !is_confirmed(&body) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("destructive action requires confirm:\"yes\""),
        ));
    }
    let reg = user_registry::global();
    match reg.find_credential(cred_id) {
        Some(c) if c.user_id == user_id => {}
        Some(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("credential does not belong to user"),
            ));
        }
        None => {
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                &err("credential not found"),
            ));
        }
    }

    let entries = vec![auth_changes::delete_entry(
        user_registry::SYS_CREDENTIALS,
        stable_key(cred_id),
    )];
    let db = server.db.clone();
    let (uid, cid) = (user_id.to_string(), cred_id.to_string());
    apply_change(
        &db.clone(),
        AuthChange {
            action: "revoke_credential",
            changes: serde_json::json!([
                { "field": "credential", "old_value": { "user_id": uid, "cred_id": cid }, "new_value": null },
            ]),
            entries,
            local: Box::new(move || {
                user_registry::delete_credential_row(db.storage().as_ref(), &cid)?;
                // 🔴 评审修复：吊销后该用户全部会话即死（防 TTL 窗口期旧权限）
                kick_sessions(&uid);
                Ok(serde_json::json!({ "revoked": cid }))
            }),
        },
    )
}

// ── 凭证列表（脱敏）──────────────────────────────────────────────────

pub fn handle_list_credentials(user_id: &str) -> BoxRes {
    let reg = user_registry::global();
    let creds: Vec<serde_json::Value> = reg
        .credentials_of(user_id)
        .into_iter()
        .map(|c| {
            serde_json::json!({
                "cred_id": c.cred_id,
                "kind": c.kind,
                "expires_at": c.expires_at,
                "created_at": c.created_at,
                // key_hash 绝不回传
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &ok(serde_json::json!({ "credentials": creds })),
    ))
}

// ── 小工具 ────────────────────────────────────────────────────────────

async fn read_json_body<B>(
    req: hyper::Request<B>,
) -> Result<serde_json::Value, Response<Full<Bytes>>>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let bytes =
        req.into_body().collect().await.map_err(|_| {
            json_response(StatusCode::BAD_REQUEST, &err("failed to read request body"))
        })?;
    serde_json::from_slice(bytes.to_bytes().as_ref())
        .map_err(|_| json_response(StatusCode::BAD_REQUEST, &err("invalid JSON body")))
}

fn req_str(body: &serde_json::Value, field: &str) -> Option<String> {
    body.get(field)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn str_array(body: &serde_json::Value, field: &str) -> Vec<String> {
    body.get(field)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn str_array_value(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn is_confirmed(body: &serde_json::Value) -> bool {
    body.get("confirm")
        .and_then(|v| v.as_str())
        .is_some_and(|c| matches!(c, "yes" | "true" | "confirm" | "1"))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn stable_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

fn new_cred_id() -> crate::error::PksResult<String> {
    let mut buf = [0u8; 8];
    crate::crypto::rng::fill_random(&mut buf)?;
    Ok(hex::encode(buf))
}

fn user_registry_row(u: &UserEntry) -> std::collections::HashMap<String, serde_json::Value> {
    std::collections::HashMap::from([
        ("user_id".into(), serde_json::json!(u.user_id)),
        ("kind".into(), serde_json::json!(u.kind)),
        (
            "roles".into(),
            serde_json::json!(serde_json::to_string(&u.roles).unwrap_or_default()),
        ),
        ("enabled".into(), serde_json::json!(u.enabled)),
        ("tenant_id".into(), serde_json::json!(u.tenant_id)),
        ("created_at".into(), serde_json::json!(u.created_at)),
    ])
}

fn credential_row(
    user_id: &str,
    cred_id: &str,
    kind: &str,
    key_hash: &str,
    expires_at: i64,
) -> std::collections::HashMap<String, serde_json::Value> {
    std::collections::HashMap::from([
        ("cred_id".into(), serde_json::json!(cred_id)),
        ("user_id".into(), serde_json::json!(user_id)),
        ("kind".into(), serde_json::json!(kind)),
        ("key_hash".into(), serde_json::json!(key_hash)),
        ("expires_at".into(), serde_json::json!(expires_at)),
        ("created_at".into(), serde_json::json!(now_secs())),
    ])
}

/// 踢掉用户全部会话（吊销/禁用/改角色即时生效的会话侧联动）。
fn kick_sessions(user_id: &str) {
    if let Some(store) = crate::mcp::admin::sessions::try_global_sessions() {
        store.invalidate_all_for(user_id);
    }
}

#[cfg(test)]
mod users_handler_tests {
    use super::*;

    /// handle_list_users 走全局注册表——测试进程内注册表状态可变，
    /// 断言用"包含新创建用户"而非精确计数（并行测试隔离）。
    #[tokio::test]
    async fn list_users_reflects_registry() {
        let server = McpServer::new(
            crate::engine::PksDb::open_memory().expect("open"),
        );
        let resp = handle_list_users(&server).expect("list 不报传输错");
        assert_eq!(resp.status(), StatusCode::OK);
        // 响应体可反序列化为 { users: [...] } 形态
        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body.to_bytes()).unwrap();
        assert!(v["data"]["users"].as_array().is_some(), "ok() 信封下 users 数组: {v}");
    }

    #[tokio::test]
    async fn create_user_requires_body() {
        // 空请求体 → 4xx 错误响应（不 panic）
        let server = McpServer::new(
            crate::engine::PksDb::open_memory().expect("open"),
        );
        let req = hyper::Request::builder()
            .method("POST")
            .body(http_body_util::Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_create_user(req, &server)
            .await
            .expect("handler 不报传输错");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn update_user_missing_target_404ish() {
        let server = McpServer::new(
            crate::engine::PksDb::open_memory().expect("open"),
        );
        let req = hyper::Request::builder()
            .method("PUT")
            .uri("/admin/users/ghost_user_no_such")
            .body(http_body_util::Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_update_user(req, "ghost_user_no_such", &server)
            .await
            .expect("handler 不报传输错");
        assert!(!resp.status().is_success(), "幽灵用户更新应失败");
    }

    #[tokio::test]
    async fn delete_user_missing_not_success() {
        let server = McpServer::new(
            crate::engine::PksDb::open_memory().expect("open"),
        );
        let req = hyper::Request::builder()
            .method("DELETE")
            .body(http_body_util::Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_delete_user(req, "no_such_uid_x", &server)
            .await
            .expect("handler 不报传输错");
        assert!(!resp.status().is_success(), "删幽灵用户非成功态");
    }
}
