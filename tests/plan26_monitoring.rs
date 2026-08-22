//! Plan 26 阶段 3.5：监控配置热调集成测试。
//!
//! - MonitoringSystem 阈值覆盖语义：set 后 effective 立即反映；0 = 回落基线。
//! - GET/PUT /api/monitoring HTTP 全链路。
//!
//! 独立测试目标（--test plan26_monitoring）：只编译本文件 + lib。
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;
use pks_db::monitoring::{MonitoringConfig, MonitoringSystem};

/// 覆盖与回落语义（单元层）。
#[test]
fn slow_query_threshold_override_and_release() {
    let ms = MonitoringSystem::new(MonitoringConfig::default());
    assert_eq!(ms.effective_slow_query_threshold_ms(), 100, "baseline");

    ms.set_slow_query_threshold(500);
    assert_eq!(ms.effective_slow_query_threshold_ms(), 500, "override");

    // effective_config 同步反映
    let cfg = ms.effective_config();
    assert_eq!(cfg.slow_query_threshold_ms, 500);
    // 其余字段原样
    assert!(cfg.enable_performance);
    assert_eq!(cfg.metrics_retention_secs, 3600);

    // 0 = 解除覆盖回落基线
    ms.set_slow_query_threshold(0);
    assert_eq!(ms.effective_slow_query_threshold_ms(), 100, "release");
}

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
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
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

fn make_server() -> (McpServer, tempfile::TempDir) {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    (McpServer::new(db), temp)
}

/// GET → PUT → GET：阈值热调经 HTTP 生效并回读一致。
#[tokio::test]
async fn monitoring_http_get_put_roundtrip() {
    let (server, _temp) = make_server();

    // GET 初始（默认 100）
    let resp = dispatch(
        build_test_request(Method::GET, "/api/monitoring", None),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    assert_eq!(
        body["data"]["slow_query_threshold_ms"],
        serde_json::json!(100)
    );

    // PUT 热调
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/monitoring",
            Some(r#"{"slow_query_threshold_ms": 250}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));

    // GET 回读 = 新值（McpServer.db 私有，端点回读即生效验证）
    let resp = dispatch(
        build_test_request(Method::GET, "/api/monitoring", None),
        &server,
    )
    .await;
    let body = body_json(resp).await;
    assert_eq!(
        body["data"]["slow_query_threshold_ms"],
        serde_json::json!(250)
    );
}

/// PUT 非法值：400；缺字段：400。
#[tokio::test]
async fn monitoring_http_put_invalid_rejected() {
    let (server, _temp) = make_server();

    // 缺字段
    let resp = dispatch(
        build_test_request(Method::PUT, "/api/monitoring", Some("{}".to_string())),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);

    // 类型错
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/monitoring",
            Some(r#"{"slow_query_threshold_ms": "fast"}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);
    // 未动：GET 回读仍是基线
    let resp = dispatch(
        build_test_request(Method::GET, "/api/monitoring", None),
        &server,
    )
    .await;
    let body = body_json(resp).await;
    assert_eq!(
        body["data"]["slow_query_threshold_ms"],
        serde_json::json!(100)
    );
}
