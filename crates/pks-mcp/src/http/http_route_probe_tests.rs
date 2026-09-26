use super::*;
use crate::mcp::server::McpServer;
use crate::auth::session::SessionStore;

async fn dispatch(
    method: &str,
    path: &str,
    server: &McpServer,
) -> Response<Full<Bytes>> {
    let sessions = SessionManager::new();
    let auth_sessions = SessionStore::with_policy(
        crate::auth::session::DEFAULT_SESSION_TTL_SECS,
        crate::auth::session::DEFAULT_MAX_SESSIONS_PER_PRINCIPAL,
        crate::auth::session::SessionPolicy::default(),
    );
    let sm9: Sm9AuthRef = Default::default();
    let limiter = RateLimiter::new(
        crate::protocol::rate_limiter::RateLimitConfig::default(),
    );
    let req = Request::builder()
        .method(method)
        .uri(path)
        .body(Full::<Bytes>::new(Bytes::new()))
        .unwrap();
    handle_request(
        req,
        server,
        &sessions,
        &None,
        &limiter,
        "127.0.0.1:0",
        &auth_sessions,
        &sm9,
    )
    .await
    .expect("router 不报传输错")
}

fn server() -> McpServer {
    McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
}

#[tokio::test]
async fn unknown_path_returns_404_family() {
    // 产品行为：未知路径命中静态服务兜底（SPA fallback 200）或 404——锁不 panic + 非 5xx
    let resp = dispatch("GET", "/no_such_path_at_all", &server()).await;
    assert!(
        !resp.status().is_server_error(),
        "未知路径不 5xx: {}",
        resp.status()
    );
}

#[tokio::test]
async fn health_endpoint_reachable() {
    let resp = dispatch("GET", "/health", &server()).await;
    assert_ne!(resp.status(), StatusCode::NOT_FOUND, "/health 应被路由");
    assert!(resp.status().is_success(), "{}", resp.status());
}

#[tokio::test]
async fn method_mismatch_not_500() {
    // DELETE /health：方法不匹配 → 4xx（非 500 panic）
    let resp = dispatch("DELETE", "/health", &server()).await;
    assert!(!resp.status().is_server_error(), "{}", resp.status());
}
