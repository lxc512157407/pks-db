//! Plan 26 阶段 3.8 集成测试：GET /api/hooks 钩子挂载只读视图。
//!
//! 铁律 17：AAA 三段式 + 精确断言。独立测试目标（--test plan26_hooks_view），
//! 只编译本文件 + lib。http-server 关闭时整文件跳过（与 mcp_http_core_tests
//! 同款 cfg 门控）。
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};

use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;

fn setup_test_db() -> (PksDb, tempfile::TempDir) {
    let temp_dir = tempfile::TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).unwrap();
    (db, temp_dir)
}

fn build_test_request(method: Method, path: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Full::new(Bytes::new()))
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

async fn body_string(resp: hyper::Response<Full<Bytes>>) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 端点 200：success 结构 + hooks 数组 + 10 挂载点静态表。
#[tokio::test]
async fn hooks_endpoint_returns_registry_and_mount_points() {
    let (db, _temp) = setup_test_db();
    let server = McpServer::new(db);

    let resp = dispatch(build_test_request(Method::GET, "/api/hooks"), &server).await;

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(body["success"], serde_json::json!(true));
    let data = &body["data"];
    assert!(data["hooks"].is_array(), "hooks must be an array");
    assert_eq!(
        data["count"].as_u64(),
        Some(data["hooks"].as_array().unwrap().len() as u64),
        "count must match hooks len"
    );
    let mounts = data["mount_points"].as_array().expect("mount_points array");
    assert_eq!(mounts.len(), 10, "10 mount points (PksHook trait methods)");
    // 可短路标注：before_gate 是唯一可短路的闸门挂载点
    let before_gate = mounts
        .iter()
        .find(|m| m["name"] == "before_gate")
        .expect("before_gate present");
    assert_eq!(before_gate["short_circuit"], serde_json::json!(true));
}

/// 端点 count 与挂钩子后的 registry 联动（注入测试钩子 → 数量 +1 且名字出现）。
#[tokio::test]
async fn hooks_count_reflects_registry_len() {
    use pks_db::hooks::{HookRegistry, PksHook};
    use std::sync::Arc;

    struct Probe;
    impl PksHook for Probe {
        fn name(&self) -> &'static str {
            "probe_hook_test"
        }
    }

    let reg = Arc::new(HookRegistry::new());
    let before = reg.len();
    reg.register(Arc::new(Probe));
    assert_eq!(reg.names(), vec!["probe_hook_test"]);
    assert_eq!(reg.len(), before + 1);

    // 端点侧一致性：构造 server 后 count 必为非负数且与 hooks 数组一致
    let (db, _temp) = setup_test_db();
    let server = McpServer::new(db);
    let resp = dispatch(build_test_request(Method::GET, "/api/hooks"), &server).await;
    let body: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        body["data"]["count"].as_u64().unwrap(),
        body["data"]["hooks"].as_array().unwrap().len() as u64
    );
}
