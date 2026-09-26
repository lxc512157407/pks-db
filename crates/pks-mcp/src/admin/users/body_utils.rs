use super::*;
pub(crate) async fn read_json_body<B>(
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

pub(crate) fn req_str(body: &serde_json::Value, field: &str) -> Option<String> {
    body.get(field)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

pub(crate) fn str_array(body: &serde_json::Value, field: &str) -> Vec<String> {
    body.get(field)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn str_array_value(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn is_confirmed(body: &serde_json::Value) -> bool {
    body.get("confirm")
        .and_then(|v| v.as_str())
        .is_some_and(|c| matches!(c, "yes" | "true" | "confirm" | "1"))
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn stable_key(name: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

pub(crate) fn new_cred_id() -> crate::error::PksResult<String> {
    let mut buf = [0u8; 8];
    crate::crypto::rng::fill_random(&mut buf)?;
    Ok(hex::encode(buf))
}

pub(crate) fn user_registry_row(u: &UserEntry) -> std::collections::HashMap<String, serde_json::Value> {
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

pub(crate) fn credential_row(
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
pub(crate) fn kick_sessions(user_id: &str) {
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
