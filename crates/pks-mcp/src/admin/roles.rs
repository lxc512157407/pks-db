//! 角色管理 Admin API（plan31 2.1）。
//!
//! 路由（`route_admin_api`，check_auth + admin_gate B 类门）：
//! - `GET    /api/roles`           全部角色（内置 + 自定义，权限矩阵 JSON）
//! - `POST   /api/roles`           创建自定义角色（name + permissions）
//! - `PUT    /api/roles/{name}`    改权限矩阵（整体替换）
//! - `DELETE /api/roles/{name}`    删自定义角色（confirm；builtin 拒绝）
//!
//! 集群形态：ACL entry（CreateRole/Grant/…）走 Raft 复制（state_machine
//! 既有消费端）+ `__pks_roles` 表行 DML entry 同批（持久化 + 快照恢复携带）。
//! 单节点：RoleRegistry 直调 + 表行直写。
//!
//! builtin 角色（7 个）的事实源是代码——不可创建同名/不可改/不可删。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

use crate::auth::principal_context;
use crate::auth::rbac::{Permission, Privilege, Resource, Role};
use crate::auth::user_registry::{self};
use crate::engine::PksDb;
use crate::mcp::admin::auth_changes::{self, ApplyPath};
use crate::mcp::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use crate::storage::wal::WalEntry;

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

// ── 列表 ──────────────────────────────────────────────────────────────

/// GET /api/roles：内置 + 自定义全量（自定义来源 = 全局 RoleRegistry 快照——
/// 启动回灌 + WAL/直写路径都更新它）。
pub fn handle_list_roles(server: &McpServer) -> BoxRes {
    let reg = server.db.role_registry();
    let mut roles: Vec<serde_json::Value> = Vec::new();
    for name in reg.role_names() {
        let Some(r) = reg.get(&name) else { continue };
        roles.push(role_json(&r));
    }
    roles.sort_by(|a, b| {
        let ab = a
            .get("is_builtin")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let bb = b
            .get("is_builtin")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        bb.cmp(&ab)
            .then(a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Ok(json_response(
        StatusCode::OK,
        &ok(serde_json::json!({ "roles": roles })),
    ))
}

fn role_json(r: &Role) -> serde_json::Value {
    serde_json::json!({
        "name": r.name,
        "is_builtin": r.is_builtin,
        "permissions": r.permissions.iter().map(perm_json).collect::<Vec<_>>(),
    })
}

fn perm_json(p: &Permission) -> serde_json::Value {
    serde_json::json!({
        "privilege": format!("{:?}", p.privilege),
        "resource": resource_str(&p.resource),
        "grantable": p.grantable,
    })
}

fn resource_str(r: &Resource) -> String {
    match r {
        Resource::Cluster => "cluster".into(),
        Resource::Table(t) => format!("table:{t}"),
        Resource::TablePattern(p) => format!("pattern:{p}"),
        other => format!("{other:?}"),
    }
}

// ── 解析 ──────────────────────────────────────────────────────────────

/// 权限 JSON → Permission（privilege 用 Debug 名匹配，如 "Select"）。
fn parse_permission(v: &serde_json::Value) -> Result<Permission, String> {
    let privilege = v
        .get("privilege")
        .and_then(|p| p.as_str())
        .ok_or("permission missing 'privilege'")?;
    let privilege = parse_privilege(privilege).ok_or(format!("unknown privilege '{privilege}'"))?;
    let resource = v
        .get("resource")
        .and_then(|r| r.as_str())
        .ok_or("permission missing 'resource'")?;
    let resource = parse_resource(resource)?;
    let grantable = v.get("grantable").and_then(|g| g.as_bool()).unwrap_or(true);
    Ok(Permission {
        privilege,
        resource,
        grantable,
    })
}

fn parse_privilege(name: &str) -> Option<Privilege> {
    use Privilege::*;
    Some(match name {
        "CreateTable" => CreateTable,
        "Drop" => Drop,
        "Alter" => Alter,
        "Truncate" => Truncate,
        "CreateNamespace" => CreateNamespace,
        "ManageUsers" => ManageUsers,
        "ManageRoles" => ManageRoles,
        "ClusterAdmin" => ClusterAdmin,
        "Backup" => Backup,
        "Export" => Export,
        "TransactionControl" => TransactionControl,
        "Select" => Select,
        "Insert" => Insert,
        "Update" => Update,
        "Delete" => Delete,
        "References" => References,
        "Usage" => Usage,
        "Execute" => Execute,
        _ => return None,
    })
}

fn parse_resource(s: &str) -> Result<Resource, String> {
    if s == "cluster" {
        return Ok(Resource::Cluster);
    }
    if let Some(t) = s.strip_prefix("table:") {
        return Ok(Resource::Table(t.into()));
    }
    if let Some(p) = s.strip_prefix("pattern:") {
        return Ok(Resource::TablePattern(p.into()));
    }
    Err(format!(
        "resource must be 'cluster' | 'table:<name>' | 'pattern:<glob>', got '{s}'"
    ))
}

// ── 创建 ──────────────────────────────────────────────────────────────

pub async fn handle_create_role<B>(req: hyper::Request<B>, server: &McpServer) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let Some(name) = body.get("name").and_then(|v| v.as_str()).map(String::from) else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("missing 'name'"),
        ));
    };
    if name.is_empty()
        || name.len() > 64
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("role name: 1..=64 chars of [A-Za-z0-9_]"),
        ));
    }
    let reg = server.db.role_registry();
    if reg.get(&name).is_some() {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err("role already exists"),
        ));
    }
    let perms_json = body
        .get("permissions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut permissions = Vec::new();
    for p in &perms_json {
        match parse_permission(p) {
            Ok(pm) => permissions.push(pm),
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e))),
        }
    }
    let role = Role {
        name: name.clone(),
        permissions,
        is_builtin: false,
    };

    let entries = match role_entries_create(&role) {
        Ok(e) => e,
        Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    };

    let db = server.db.clone();
    apply_role_change(
        &db.clone(),
        "create_role",
        serde_json::json!([{ "field": "role", "old_value": null, "new_value": name }]),
        entries,
        move || {
            let reg = db.role_registry();
            reg.register(role.clone());
            user_registry::write_role_row(db.storage().as_ref(), &role)?;
            Ok(serde_json::json!({ "role": role.name }))
        },
    )
}

/// CreateRole ACL entry + `__pks_roles` 行 DML entry（同批：内存 + 持久化）。
fn role_entries_create(role: &Role) -> crate::error::PksResult<Vec<WalEntry>> {
    let acl = auth_changes::create_role_entry(role)?;
    let row = std::collections::HashMap::from([
        ("role_name".to_string(), serde_json::json!(role.name)),
        (
            "role_json".to_string(),
            serde_json::json!(serde_json::to_string(role).unwrap_or_default()),
        ),
        ("is_builtin".to_string(), serde_json::json!(false)),
        (
            "created_at".to_string(),
            serde_json::json!(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0)
            ),
        ),
    ]);
    let dml = auth_changes::dml_entry(
        crate::storage::wal::WalOpType::Insert,
        user_registry::SYS_ROLES,
        stable_key(&role.name),
        auth_changes::ROLES_FIELD_ORDER,
        &row,
    )?;
    Ok(vec![acl, dml])
}

// ── 更新（权限矩阵整体替换）───────────────────────────────────────────

pub async fn handle_update_role<B>(req: hyper::Request<B>, name: &str, server: &McpServer) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let reg = server.db.role_registry();
    let Some(existing) = reg.get(name) else {
        return Ok(json_response(StatusCode::NOT_FOUND, &err("role not found")));
    };
    if existing.is_builtin {
        return Ok(json_response(
            StatusCode::FORBIDDEN,
            &err("builtin roles are defined in code and cannot be modified"),
        ));
    }
    let old_perms = existing.permissions.clone();
    let perms_json = body
        .get("permissions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut permissions = Vec::new();
    for p in &perms_json {
        match parse_permission(p) {
            Ok(pm) => permissions.push(pm),
            Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e))),
        }
    }
    let role = Role {
        name: name.to_string(),
        permissions,
        is_builtin: false,
    };

    // 更新 = DropRole + CreateRole（ACL 语义无 "Replace" op；state_machine 的
    // create_role 幂等覆盖 + grant 逐条，重建等价整体替换）
    let entries = match role_entries_replace(&role) {
        Ok(e) => e,
        Err(e) => return Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    };

    let db = server.db.clone();
    let role_name = name.to_string();
    apply_role_change(
        &db.clone(),
        "update_role",
        serde_json::json!([
            { "field": "permissions", "old_value": old_perms.iter().map(perm_json).collect::<Vec<_>>(),
              "new_value": role.permissions.iter().map(perm_json).collect::<Vec<_>>() },
        ]),
        entries,
        move || {
            let reg = db.role_registry();
            reg.register(role.clone());
            user_registry::write_role_row(db.storage().as_ref(), &role)?;
            Ok(serde_json::json!({ "role": role_name }))
        },
    )
}

fn role_entries_replace(role: &Role) -> crate::error::PksResult<Vec<WalEntry>> {
    // ACL：CreateRole（幂等覆盖既有定义）足够——state_machine create_role
    // insert 覆盖同名词色；不必 Drop+Create（Drop 在 follower 上可能早于
    // 引用它的授权检查，闪断不安全）。
    role_entries_create(role)
}

// ── 删除 ──────────────────────────────────────────────────────────────

pub async fn handle_delete_role<B>(req: hyper::Request<B>, name: &str, server: &McpServer) -> BoxRes
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !body
        .get("confirm")
        .and_then(|v| v.as_str())
        .is_some_and(|c| matches!(c, "yes" | "true" | "confirm" | "1"))
    {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("destructive action requires confirm:\"yes\""),
        ));
    }
    let reg = server.db.role_registry();
    let Some(existing) = reg.get(name) else {
        return Ok(json_response(StatusCode::NOT_FOUND, &err("role not found")));
    };
    if existing.is_builtin {
        return Ok(json_response(
            StatusCode::FORBIDDEN,
            &err("cannot drop builtin role"),
        ));
    }

    let mut entries = vec![auth_changes::drop_role_entry(name)];
    entries.push(auth_changes::delete_entry(
        user_registry::SYS_ROLES,
        stable_key(name),
    ));

    let db = server.db.clone();
    let role_name = name.to_string();
    apply_role_change(
        &db.clone(),
        "delete_role",
        serde_json::json!([{ "field": "role", "old_value": role_name, "new_value": null }]),
        entries,
        move || {
            let reg = db.role_registry();
            reg.drop_role(&role_name)?;
            user_registry::delete_role_row(db.storage().as_ref(), &role_name)?;
            Ok(serde_json::json!({ "dropped": role_name }))
        },
    )
}

// ── 变更执行器（与 users.rs apply_change 同构，角色版本）───────────────

fn apply_role_change<F>(
    db: &PksDb,
    action: &str,
    changes: serde_json::Value,
    entries: Vec<WalEntry>,
    local: F,
) -> BoxRes
where
    F: FnOnce() -> crate::error::PksResult<serde_json::Value>,
{
    let operator = principal_context::current()
        .map(|p| p.id)
        .unwrap_or_else(|| "unknown".into());

    let result = match auth_changes::submit(db, entries) {
        Ok(ApplyPath::Raft) => Ok(serde_json::json!({ "replicated": true })),
        Ok(ApplyPath::Local { reason }) => {
            tracing::debug!(reason, action, "auth change applied locally");
            local()
        }
        Err(e) => Err(e),
    };

    let fail_msg;
    let audit_result: &str = match &result {
        Ok(_) => "success",
        Err(e) => {
            let short: String = e.to_string().chars().take(200).collect();
            fail_msg = format!("failed: {short}");
            &fail_msg
        }
    };
    let _ = db
        .executor
        .audit_manager
        .record_config_change(&operator, changes, audit_result, None);

    match result {
        Ok(data) => Ok(json_response(StatusCode::OK, &ok(data))),
        Err(e) => Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    }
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

fn stable_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

#[cfg(test)]
mod roles_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn list_roles_returns_builtin_envelope() {
        let resp = handle_list_roles(&server()).expect("list roles");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let body = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body.to_bytes()).unwrap();
        // ok() 信封 + roles 数组（内置角色至少 public/super_admin 存在）
        let roles = v["data"]["roles"].as_array().expect("roles 数组");
        let names: Vec<String> = roles
            .iter()
            .filter_map(|r| r["name"].as_str().map(String::from))
            .collect();
        assert!(names.iter().any(|n| n.contains("public")), "内置 public: {names:?}");
    }

    #[tokio::test]
    async fn create_role_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_create_role(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn update_role_ghost_not_success() {
        let req = hyper::Request::builder()
            .method("PUT")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_update_role(req, "ghost_role_x", &server())
            .await
            .expect("handler");
        assert!(!resp.status().is_success(), "幽灵角色更新失败");
    }

    #[tokio::test]
    async fn delete_role_ghost_not_success() {
        let req = hyper::Request::builder()
            .method("DELETE")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_delete_role(req, "ghost_role_x", &server())
            .await
            .expect("handler");
        assert!(!resp.status().is_success(), "幽灵角色删除非成功");
    }
}
