//! Plan 26 阶段 3.9：审计保留期分类管控 + 状态/链校验端点集成测试。
//!
//! - audit 段运行时改动 = class-C 明确拒绝（retention 参数构建期 move 进 GC 线程，
//!   静默热改 = 假热切换：配置说 7 天、线程仍跑旧值）。
//! - GET /api/audit/status：计数 + 构建期 retention 只读展示。
//! - POST /api/audit/verify：SM3 链完整性（空表/正常写入后均应 chain_intact=true）。
//!
//! 独立测试目标（--test plan26_audit）：只编译本文件 + lib。
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;

/// class-C 拒绝：PUT /api/config 改 audit.retention_days → failed 报告含 class-C。
#[tokio::test]
async fn audit_section_runtime_change_rejected_as_class_c() {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    let server = McpServer::new(db);

    // 读当前配置作为基底
    let resp = dispatch(
        build_test_request(Method::GET, "/api/config"),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    let mut config = body["data"]["config"].clone();
    assert!(config.is_object(), "config snapshot is an object");
    // 改 retention_days（0 → 7）
    config["audit"]["retention_days"] = serde_json::json!(7);

    let resp = dispatch(
        build_test_request_with_body(
            Method::PUT,
            "/api/config",
            serde_json::to_string(&serde_json::json!({
                "config": config,
                "persist": false,
            }))
            .unwrap(),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    // 部分应用报告中 audit 段必须出现在 failed_fields 且错误消息含 class-C
    let failed = serde_json::to_string(&body["data"]["failed_fields"]).unwrap_or_default();
    assert!(
        failed.contains("audit"),
        "audit change must be reported, got: {failed}"
    );
    assert!(
        failed.contains("class-C"),
        "audit rejection must be class-C, got: {failed}"
    );
}

/// GET /api/audit/status：结构 + retention 构建期只读 + enabled 反映。
#[tokio::test]
async fn audit_status_reports_build_time_retention() {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(Method::GET, "/api/audit/status"),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    // 默认配置：retention_days=0（禁用）、gc=3600、enabled=true
    assert_eq!(body["data"]["retention"]["retention_days"], serde_json::json!(0));
    assert_eq!(body["data"]["retention"]["enabled"], serde_json::json!(false));
    assert_eq!(body["data"]["retention"]["gc_interval_secs"], serde_json::json!(3600));
    assert_eq!(body["data"]["audit_enabled"], serde_json::json!(true));
    assert!(
        body["data"]["total"].is_u64(),
        "total is a counter"
    );
}

/// POST /api/audit/verify：空表/少量记录链完整（fail-open 降级时 checked=0 也算 intact）。
#[tokio::test]
async fn audit_verify_chain_endpoint() {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(Method::POST, "/api/audit/verify"),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    // 空表降级（storage 未 attach / Weak 已释放）时也算 intact：无数据即无断裂
    let intact = body["data"]["chain_intact"].as_bool().unwrap_or(false);
    assert!(
        intact,
        "empty/degraded audit store must verify as intact, got: {}",
        body["data"]["first_break"]
    );
    assert!(body["data"]["checked"].is_u64());
}

fn build_test_request(method: Method, path: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Full::new(Bytes::new()))
        .unwrap()
}

fn build_test_request_with_body(method: Method, path: &str, body: String) -> Request<Full<Bytes>> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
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
