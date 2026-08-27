//! Plan 26 阶段 3.1 集成测试：GET /api/config/effective 生效配置 + 来源层。
//!
//! 独立测试目标（--test plan26_effective_config）；http-server 关闭时跳过。
//! env/进程级 static（PKS_CONFIG_PATH、原子覆盖）用例内保存/恢复 + 串行锁。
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

async fn body_json(resp: hyper::Response<Full<Bytes>>) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// 进程级原子参数串行锁 + Drop 清零（ParamGuard 模式）：
/// EF_SEARCH_RUNTIME 是全局 static，--test-threads=2 下 hot-swap 用例写入
/// 会与 all_defaults 的 flatten 断言窗口交叉（曾实测 flaky）。
struct RuntimeParamGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
}
impl RuntimeParamGuard {
    fn new() -> Self {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
            std::sync::OnceLock::new();
        let guard = LOCK
            .get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Self { _guard: guard }
    }
}
impl Drop for RuntimeParamGuard {
    fn drop(&mut self) {
        #[cfg(feature = "vector-search")]
        pks_db::storage::vector::EF_SEARCH_RUNTIME
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 全默认配置：所有字段 source=default；runtime_overrides 空。
#[tokio::test]
async fn effective_config_all_defaults() {
    let _guard = RuntimeParamGuard::new();
    let (db, _temp) = setup_test_db();
    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(Method::GET, "/api/config/effective"),
        &server,
    )
    .await;

    assert_eq!(resp.status(), 200);
    let body = body_json(resp).await;
    assert_eq!(body["success"], serde_json::json!(true));
    let data = &body["data"];

    // 典型默认字段
    let ef = &data["fields"]["hnsw.ef_search"];
    assert_eq!(ef["value"], serde_json::json!(100));
    assert_eq!(ef["source"], serde_json::json!("default"));

    // runtime 覆盖未布防
    assert_eq!(
        data["runtime_overrides"].as_array().unwrap().len(),
        0,
        "no override armed on fresh db"
    );
    // 分层覆盖诚实为空
    assert_eq!(data["instance_overrides"].as_array().unwrap().len(), 0);
    assert_eq!(data["table_overrides"].as_array().unwrap().len(), 0);
}

/// 热切换后：变更字段 source=runtime（无 pks.toml 时）。
#[tokio::test]
async fn effective_config_marks_hot_swapped_field_runtime() {
    let _guard = RuntimeParamGuard::new();
    let (db, _temp) = setup_test_db();
    // 先热切换 hnsw.ef_search（走 PUT 语义的底层通道，避免拼 HTTP body）
    let mut cfg = db.config().as_ref().clone();
    cfg.hnsw.ef_search = 250;
    let report = db.update_config(cfg).unwrap();
    assert!(report.applied.contains(&"hnsw.ef_search".to_string()));

    let server = McpServer::new(db);

    let resp = dispatch(
        build_test_request(Method::GET, "/api/config/effective"),
        &server,
    )
    .await;

    let body = body_json(resp).await;
    let ef = &body["data"]["fields"]["hnsw.ef_search"];
    assert_eq!(ef["value"], serde_json::json!(250));
    assert_eq!(ef["source"], serde_json::json!("runtime"));

    // 原子覆盖同步布防：runtime_overrides 报告该字段
    let overrides = body["data"]["runtime_overrides"].as_array().unwrap();
    assert!(
        overrides.iter().any(|o| o["field"] == "hnsw.ef_search"),
        "override must be reported: {overrides:?}"
    );
    // 清理由 RuntimeParamGuard::drop 统一承担（panic 路径也清零）
}
