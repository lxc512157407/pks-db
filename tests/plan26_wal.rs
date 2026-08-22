//! Plan 26 阶段 3.6：WAL/攒批窗口热调集成测试。
//!
//! - BatchPolicyRuntime 覆盖语义：set 后 effective_policy 立即反映；
//!   0 = 解除覆盖回落基线（flush_bytes_threshold 例外——0 是合法值"禁用字节触发"，
//!   解除需专用 release_flush_bytes_override）。
//! - GET/PUT /api/wal HTTP 全链路：shared_wal 在位（distributed）与缺失（嵌入式）两面。
//!
//! 独立测试目标（--test plan26_wal）：只编译本文件 + lib。
#![cfg(feature = "http-server")]

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;
use pks_db::storage::wal::{GroupCommitWal, WalConfig};

/// 单元层：覆盖 / 回落 / flush 专用解除 / 0=显式禁用。
#[test]
fn batch_policy_override_and_release() {
    let temp = tempfile::TempDir::new().unwrap();
    let wal = GroupCommitWal::new(WalConfig::new(temp.path().join("wal.log"))).unwrap();

    // 基线（WalConfig::new 默认）
    let p = wal.effective_policy();
    assert_eq!(p.max_batch, 64, "baseline max_batch");
    assert_eq!(p.max_wait.as_millis(), 1, "baseline max_wait");
    assert_eq!(p.flush_bytes_threshold, 4096, "baseline flush bytes");
    assert_eq!(p.max_size, 256 * 1024 * 1024, "baseline max_size");

    // 全字段覆盖
    wal.set_runtime_policy(Some(128), Some(5), Some(16384), Some(1024 * 1024 * 1024));
    let p = wal.effective_policy();
    assert_eq!(p.max_batch, 128, "override max_batch");
    assert_eq!(p.max_wait.as_millis(), 5, "override max_wait");
    assert_eq!(p.flush_bytes_threshold, 16384, "override flush bytes");
    assert_eq!(p.max_size, 1024 * 1024 * 1024, "override max_size");

    // 部分解除（0 = 回落基线，只对该字段）
    wal.set_runtime_policy(Some(0), None, None, None);
    let p = wal.effective_policy();
    assert_eq!(p.max_batch, 64, "release max_batch");
    assert_eq!(p.max_wait.as_millis(), 5, "others keep override");

    // flush_bytes_threshold = 0 是合法值（显式禁用字节触发），不是解除
    wal.set_runtime_policy(None, None, Some(0), None);
    assert_eq!(wal.effective_policy().flush_bytes_threshold, 0, "explicit disable");
    // 专用解除方法回落基线
    wal.release_flush_bytes_override();
    assert_eq!(
        wal.effective_policy().flush_bytes_threshold,
        4096,
        "release flush bytes"
    );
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

/// 嵌入式（无 shared_wal）：GET 诚实 running=false；PUT 409。
#[tokio::test]
async fn wal_http_embedded_degrades_honestly() {
    let (server, _temp) = make_server();

    let resp = dispatch(
        build_test_request(Method::GET, "/api/wal", None),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    assert_eq!(body["data"]["running"], serde_json::json!(false));

    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/wal",
            Some(r#"{"max_batch": 128}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 409);
}

/// shared_wal 在位（distributed）：GET 基线 → PUT 热调 → GET 回读新值 → PUT 0 解除回落。
#[cfg(feature = "distributed")]
#[tokio::test]
async fn wal_http_roundtrip_via_shared_wal() {
    use pks_db::distributed::shared_wal::single_node_shared_wal;

    let temp = tempfile::TempDir::new().unwrap();
    let wal = Arc::new(
        GroupCommitWal::new(WalConfig::new(temp.path().join("wal.log"))).unwrap(),
    );
    let db = pks_db::engine::PksDbBuilder::persistent(temp.path().join("t.db"))
        .with_shared_wal(single_node_shared_wal(
            wal,
            temp.path().join("wal.log"),
        ))
        .build()
        .unwrap();
    let server = McpServer::new(db);

    // GET：基线
    let resp = dispatch(
        build_test_request(Method::GET, "/api/wal", None),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["data"]["running"], serde_json::json!(true));
    assert_eq!(body["data"]["max_batch"], serde_json::json!(64));
    assert_eq!(body["data"]["max_wait_ms"], serde_json::json!(1));

    // PUT 热调两字段
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/wal",
            Some(r#"{"max_batch": 128, "max_wait_ms": 5}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    assert_eq!(body["data"]["policy"]["max_batch"], serde_json::json!(128));
    assert_eq!(body["data"]["policy"]["max_wait_ms"], serde_json::json!(5));

    // GET 回读 = 新值（热调生效证据）
    let resp = dispatch(
        build_test_request(Method::GET, "/api/wal", None),
        &server,
    )
    .await;
    let body = body_json(resp).await;
    assert_eq!(body["data"]["max_batch"], serde_json::json!(128));
    assert_eq!(body["data"]["max_wait_ms"], serde_json::json!(5));
    assert_eq!(
        body["data"]["flush_bytes_threshold"],
        serde_json::json!(4096),
        "untouched field keeps baseline"
    );

    // PUT 0 = 解除覆盖回落基线
    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/wal",
            Some(r#"{"max_batch": 0, "max_wait_ms": 0}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 200);
    let resp = dispatch(
        build_test_request(Method::GET, "/api/wal", None),
        &server,
    )
    .await;
    let body = body_json(resp).await;
    assert_eq!(body["data"]["max_batch"], serde_json::json!(64), "released");
    assert_eq!(body["data"]["max_wait_ms"], serde_json::json!(1), "released");
}

/// PUT 非法值：类型错 400 且不动基线。
#[cfg(feature = "distributed")]
#[tokio::test]
async fn wal_http_put_invalid_rejected() {
    use pks_db::distributed::shared_wal::single_node_shared_wal;

    let temp = tempfile::TempDir::new().unwrap();
    let wal = Arc::new(
        GroupCommitWal::new(WalConfig::new(temp.path().join("wal.log"))).unwrap(),
    );
    let db = pks_db::engine::PksDbBuilder::persistent(temp.path().join("t.db"))
        .with_shared_wal(single_node_shared_wal(
            wal,
            temp.path().join("wal.log"),
        ))
        .build()
        .unwrap();
    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(
            Method::PUT,
            "/api/wal",
            Some(r#"{"max_batch": "big"}"#.to_string()),
        ),
        &server,
    )
    .await;
    assert_eq!(resp.status(), 400);

    // 未动：GET 回读仍是基线
    let resp = dispatch(
        build_test_request(Method::GET, "/api/wal", None),
        &server,
    )
    .await;
    let body = body_json(resp).await;
    assert_eq!(body["data"]["max_batch"], serde_json::json!(64));
}
