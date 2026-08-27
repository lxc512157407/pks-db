//! Plan 26 阶段 3.4：限流热调集成测试。
//!
//! - RateLimiter 运行时覆盖语义：set_runtime_params 后 check 立即按新额度判；
//!   覆盖回落（0/0）恢复基线。
//! - GET/PUT /api/limits HTTP 全链路（handle_request，GLOBAL_LIMITER 注入）。
//!
//! 独立测试目标（--test plan26_rate_limits）：只编译本文件 + lib。
//! GLOBAL_LIMITER 是进程级 OnceLock：本目标内先注入即独占（无其它用例竞争）。
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::admin::limits::set_global_limiter;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;
use pks_db::protocol::rate_limiter::{RateLimitConfig, RateLimiter};

fn make_limiter(max_requests: u32) -> std::sync::Arc<RateLimiter> {
    std::sync::Arc::new(RateLimiter::new(RateLimitConfig {
        window_secs: 60,
        max_requests,
        max_clients: std::num::NonZeroUsize::new(100).unwrap(),
        cleanup_interval_secs: 60,
    }))
}

/// 运行时收紧额度：立即生效（后续 check 按新额度判）。
#[test]
fn runtime_tighten_takes_effect_immediately() {
    let limiter = make_limiter(100);

    // 基线：3 个请求全过
    for _ in 0..3 {
        assert!(limiter.check("c1"));
    }

    // 热调收紧到 5：已计 3，第 4/5 过，第 6 拒
    limiter.set_runtime_params(60, 5);
    assert!(limiter.check("c1"), "4th within tightened budget");
    assert!(limiter.check("c1"), "5th within tightened budget");
    assert!(!limiter.check("c1"), "6th must be rejected after tighten");

    // 新客户端立即按新额度
    for _ in 0..5 {
        assert!(limiter.check("c2"));
    }
    assert!(!limiter.check("c2"));
}

/// 覆盖解除（回落基线）：0/0 = 回落 config 基线。
#[test]
fn runtime_override_release_falls_back_to_baseline() {
    let limiter = make_limiter(10);
    limiter.set_runtime_params(60, 3);
    for _ in 0..3 {
        assert!(limiter.check("c1"));
    }
    assert!(!limiter.check("c1"), "tightened to 3");

    // 解除覆盖 → 回落基线 10
    limiter.set_runtime_params(0, 0);
    assert!(limiter.check("c1"), "count=4 <= baseline 10");
    // effective_config 报告基线值
    let cfg = limiter.effective_config();
    assert_eq!(cfg.max_requests, 10);
    assert_eq!(cfg.window_secs, 60);
}

/// effective_config 反映覆盖值（GET /api/limits 的数据源）。
#[test]
fn effective_config_reports_override() {
    let limiter = make_limiter(1000);
    limiter.set_runtime_params(30, 500);
    let cfg = limiter.effective_config();
    assert_eq!(cfg.window_secs, 30);
    assert_eq!(cfg.max_requests, 500);
    // 构建期参数原样透传
    assert_eq!(cfg.max_clients.get(), 100);
    assert_eq!(cfg.cleanup_interval_secs, 60);
}

// =========================================================================
// HTTP 全链路
// =========================================================================

fn build_test_request(method: Method, path: &str, body: Option<String>) -> Request<Full<Bytes>> {
    let mut b = Request::builder().method(method).uri(path);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Full::new(Bytes::from(body.unwrap_or_default()))).unwrap()
}

async fn dispatch(
    req: Request<Full<Bytes>>,
    server: &McpServer,
) -> hyper::Response<Full<Bytes>> {
    let sessions = SessionManager::new();
    let limiter = make_limiter(1000);
    let auth_sessions = pks_db::auth::session::SessionStore::new(3600, 100);
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<std::sync::Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

    handle_request(
        req,
        server,
        &sessions,
        &None,
        &limiter,
        "127.0.0.1:0",
        &auth_sessions,
        &sm9_auth,
    )
    .await
    .unwrap()
}

async fn body_json(resp: hyper::Response<Full<Bytes>>) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// GET → PUT → GET：热调经 HTTP 生效并回读一致。
#[tokio::test]
async fn limits_http_get_put_roundtrip() {
    // 注入专用 limiter（基线 1000）
    let shared = make_limiter(1000);
    set_global_limiter(shared.clone());

    let (db, _temp) = (
        PksDb::open_path(&tempfile::TempDir::new().unwrap().path().join("t.db")).unwrap(),
        tempfile::TempDir::new().unwrap(),
    );
    let server = McpServer::new(db);

    // GET 初始
    let resp = dispatch(build_test_request(Method::GET, "/api/limits", None), &server).await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    assert_eq!(body["data"]["running"], serde_json::json!(true));
    assert_eq!(body["data"]["max_requests"], serde_json::json!(1000));

    // PUT 收紧
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/limits",
            Some(r#"{"window_secs": 30, "max_requests": 200}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));

    // GET 回读 = 新值
    let resp = dispatch(build_test_request(Method::GET, "/api/limits", None), &server).await;
    let body = body_json(resp).await;
    assert_eq!(body["data"]["window_secs"], serde_json::json!(30));
    assert_eq!(body["data"]["max_requests"], serde_json::json!(200));

    // limiter 行为同步生效
    assert_eq!(shared.effective_config().max_requests, 200);
}

/// PUT 非法值：400 明确拒绝。
#[tokio::test]
async fn limits_http_put_invalid_rejected() {
    let shared = make_limiter(1000);
    set_global_limiter(shared.clone());

    let (db, _temp) = (
        PksDb::open_path(&tempfile::TempDir::new().unwrap().path().join("t.db")).unwrap(),
        tempfile::TempDir::new().unwrap(),
    );
    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/limits",
            Some(r#"{"max_requests": "not-a-number"}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);
    // 未动配置
    assert_eq!(shared.effective_config().max_requests, 1000);
}
