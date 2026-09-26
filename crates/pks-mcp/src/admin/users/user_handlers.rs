use super::*;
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
