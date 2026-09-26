use super::*;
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
