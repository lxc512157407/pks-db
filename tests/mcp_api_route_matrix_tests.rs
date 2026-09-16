//! /api/* 路由矩阵集成测试（plan41 §11.48）
//!
//! 差集补测：plan26/31 系列已覆盖 19 个端点（limits/wal/config/snapshot/monitoring/
//! auth/users/sessions/audit/hooks），本文件按 http.rs 注册表打**零覆盖的 60 个端点**，
//! 走真实 handle_request 全链路（限流→认证→路由→handler），复用
//! plan26_snapshot_tests.rs 的 dispatch 模式。
//!
//! 断言口径：路由级验证 = 响应不是路由器 404 兜底（body 含 "available_endpoints"
//! 标记的是路由器不认识路径，而非 handler 语义 404）。每个端点按注册方法打一次。

#![cfg(feature = "sql-core")]

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use pks_db::engine::PksDb;
use pks_db::mcp::http::handle_request;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::server::McpServer;

fn make_server() -> (McpServer, tempfile::TempDir) {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    (McpServer::new(db), temp)
}

fn req(method: Method, path: &str, body: Option<String>) -> Request<Full<Bytes>> {
    let mut b = Request::builder().method(method).uri(path);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Full::new(Bytes::from(body.unwrap_or_default()))).unwrap()
}

async fn dispatch(r: Request<Full<Bytes>>, server: &McpServer) -> (StatusCode, serde_json::Value) {
    let sessions = SessionManager::new();
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
    let auth_sessions = pks_db::auth::session::SessionStore::new(3600, 100);
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<std::sync::Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

    let resp = handle_request(
        r,
        server,
        &sessions,
        &None,
        &limiter,
        "127.0.0.1:0",
        &auth_sessions,
        &sm9_auth,
    )
    .await
    .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// 路由被识别：非路由器 404 兜底（兜底 body 带 available_endpoints 标记）
fn assert_routed(status: StatusCode, body: &serde_json::Value, what: &str) {
    let is_router_404 = status == StatusCode::NOT_FOUND
        && body.get("available_endpoints").is_some();
    assert!(
        !is_router_404,
        "{what} 落到路由器 404 兜底——路由未注册或方法不匹配 (status={status})"
    );
}

/// GET 只读端点：路由可达 + 2xx
async fn get_ok(server: &McpServer, path: &str) {
    let (status, body) = dispatch(req(Method::GET, path, None), server).await;
    assert_routed(status, &body, path);
    assert!(
        status.is_success(),
        "{path} 只读端点应 2xx，got {status}: {body}"
    );
}

/// POST 端点空体：路由可达 + handler 语义响应（400 缺参或 200，不落兜底）
async fn post_routed(server: &McpServer, path: &str) {
    let (status, body) = dispatch(
        req(Method::POST, path, Some("{}".to_string())),
        server,
    )
    .await;
    assert_routed(status, &body, path);
}

// ═══════════════════════════════════════════════════════════════════════
//  A. 系统/监控只读端点（GET → 2xx）
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn route_api_info() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/info").await;
}

#[tokio::test]
async fn route_api_health() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/health").await;
}

#[tokio::test]
async fn route_api_metrics_family() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/metrics").await;
    get_ok(&srv, "/api/metrics/json").await;
}

#[tokio::test]
async fn route_api_cache_advice() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/cache/advice").await;
}

/// GET /api/audit：审计列表（plan26_audit 只打了 status/verify 两个子路径）
#[tokio::test]
async fn route_api_audit_list() {
    let (srv, _t) = make_server();
    let (status, body) = dispatch(req(Method::GET, "/api/audit", None), &srv).await;
    assert_routed(status, &body, "GET /api/audit");
    assert!(
        status.is_success() || status == StatusCode::BAD_REQUEST,
        "audit list 应 2xx 或缺参 400，got {status}: {body}"
    );
}

/// GET /api/crypto/sm9：crypto-gm 门下返回信息；关闭门时路由占位返回 404 兜底
/// （http.rs:1099 分支——非 gm 构建落 not_found_response，属设计行为非路由缺失）
#[tokio::test]
async fn route_api_crypto_sm9_info() {
    let (srv, _t) = make_server();
    let (status, body) = dispatch(req(Method::GET, "/api/crypto/sm9", None), &srv).await;
    #[cfg(feature = "crypto-gm")]
    {
        assert_routed(status, &body, "GET /api/crypto/sm9");
        assert!(status.is_success(), "sm9 info 应 2xx，got {status}: {body}");
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        assert_eq!(status, StatusCode::NOT_FOUND, "非 gm 构建路由占位 404（设计行为）");
        assert!(body.get("available_endpoints").is_some());
    }
}

/// PUT /api/crypto/sign：签名开关（B 类热调，crypto-gm 门；空体由 handler 校验）
#[cfg(feature = "crypto-gm")]
#[tokio::test]
async fn route_api_crypto_sign_toggle() {
    let (srv, _t) = make_server();
    let (status, body) = dispatch(
        req(Method::PUT, "/api/crypto/sign", Some("{}".to_string())),
        &srv,
    )
    .await;
    assert_routed(status, &body, "PUT /api/crypto/sign");
}

/// GET /api/migration/tasks/progress：SSE 旁路在 serve_http 连接层分流
/// （http.rs SSE 分流先于 handle_request——BoxBody 装不进 Full<Bytes>），
/// in-process handle_request 打不到 → 落 404 兜底是**架构语义**非缺陷。
/// 真覆盖见 tests/mcp_sse_network_tests.rs（真 TCP 层）。
#[tokio::test]
async fn route_api_migration_tasks_progress_sse_bypassed_in_process() {
    let (srv, _t) = make_server();
    let (status, body) =
        dispatch(req(Method::GET, "/api/migration/tasks/progress", None), &srv).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "SSE 旁路不经 handle_request（设计）");
    assert!(
        body.get("available_endpoints").is_some(),
        "in-process 打 SSE 路径落路由器兜底（架构语义锁）"
    );
}

#[tokio::test]
async fn route_api_queries_slow_get_delete() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/queries/slow").await;
    let (status, body) = dispatch(req(Method::DELETE, "/api/queries/slow", None), &srv).await;
    assert_routed(status, &body, "DELETE /api/queries/slow");
}

#[tokio::test]
async fn route_api_schema_relations() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/schema/relations").await;
}

/// storage/stats 挂 object-store feature 门（http.rs:1484）
#[cfg(feature = "object-store")]
#[tokio::test]
async fn route_api_storage_stats() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/storage/stats").await;
}

#[tokio::test]
async fn route_api_system_env() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/system/env").await;
}

#[tokio::test]
async fn route_api_gpu_family() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/gpu").await;
    // PUT thresholds 带合法 JSON 体：路由可达即断言（值域由 handler 校验）
    let (status, body) = dispatch(
        req(Method::PUT, "/api/gpu/thresholds", Some("{}".to_string())),
        &srv,
    )
    .await;
    assert_routed(status, &body, "PUT /api/gpu/thresholds");
}

// ═══════════════════════════════════════════════════════════════════════
//  B. cluster / crypto 只读面
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn route_api_cluster_read_write() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/cluster").await;
    get_ok(&srv, "/api/cluster/nodes").await;
    post_routed(&srv, "/api/cluster/scale").await;
    post_routed(&srv, "/api/cluster/drain").await;
    post_routed(&srv, "/api/cluster/backup").await;
    post_routed(&srv, "/api/cluster/restore").await;
}

#[tokio::test]
async fn route_api_crypto_read() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/crypto").await;
    get_ok(&srv, "/api/crypto/env").await;
}

#[cfg(feature = "crypto-gm")]
#[tokio::test]
async fn route_api_crypto_sm_compute() {
    let (srv, _t) = make_server();
    // SM 计算端点：空体 → handler 校验响应（路由可达）
    post_routed(&srv, "/api/crypto/sm3").await;
    post_routed(&srv, "/api/crypto/sm4").await;
    post_routed(&srv, "/api/crypto/sm2").await;
}

// ═══════════════════════════════════════════════════════════════════════
//  C. 数据导入/导出/迁移（datafusion-integration 门）
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn route_api_import_family() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/import/upload").await;
    post_routed(&srv, "/api/import/preview").await;
    post_routed(&srv, "/api/import/execute").await;
}

#[tokio::test]
async fn route_api_export_family() {
    let (srv, _t) = make_server();
    // GET export/table 缺 table 参数 → handler 400（路由可达）
    let (status, body) = dispatch(req(Method::GET, "/api/export/table", None), &srv).await;
    assert_routed(status, &body, "GET /api/export/table");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    post_routed(&srv, "/api/export/query").await;
}

#[tokio::test]
async fn route_api_migration_verify_execute() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/migration/verify").await;
    post_routed(&srv, "/api/migration/execute").await;
}

#[tokio::test]
async fn route_api_migration_schedules_crud() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/migration/schedules").await;
    get_ok(&srv, "/api/migration/schedules").await;
    // DELETE/PUT 缺 rule_id → handler 400
    let (status, body) =
        dispatch(req(Method::DELETE, "/api/migration/schedules", None), &srv).await;
    assert_routed(status, &body, "DELETE /api/migration/schedules");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = dispatch(
        req(Method::PUT, "/api/migration/schedules", Some("{}".to_string())),
        &srv,
    )
    .await;
    assert_routed(status, &body, "PUT /api/migration/schedules");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    post_routed(&srv, "/api/migration/schedules/trigger").await;
}

#[tokio::test]
async fn route_api_migration_versions() {
    let (srv, _t) = make_server();
    // GET versions 缺 target_table → 400
    let (status, body) =
        dispatch(req(Method::GET, "/api/migration/versions", None), &srv).await;
    assert_routed(status, &body, "GET /api/migration/versions");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    post_routed(&srv, "/api/migration/versions/rollback").await;
}

#[tokio::test]
async fn route_api_migration_tasks_family() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/migration/tasks").await;
    post_routed(&srv, "/api/migration/tasks/create").await;
    // detail 缺 task_id → handler 错误响应（路由可达）
    let (status, body) =
        dispatch(req(Method::GET, "/api/migration/tasks/detail", None), &srv).await;
    assert_routed(status, &body, "GET /api/migration/tasks/detail");
    post_routed(&srv, "/api/migration/tasks/status").await;
    let (status, body) =
        dispatch(req(Method::DELETE, "/api/migration/tasks/delete", None), &srv).await;
    assert_routed(status, &body, "DELETE /api/migration/tasks/delete");
}

// ═══════════════════════════════════════════════════════════════════════
//  D. 备份/恢复 + 外部数据源 + 映射模板
// ═══════════════════════════════════════════════════════════════════════

/// backup/restore 端点挂 object-store feature 门（http.rs:1493）
#[cfg(feature = "object-store")]
#[tokio::test]
async fn route_api_backup_restore() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/backup/table").await;
    post_routed(&srv, "/api/backup/all").await;
    post_routed(&srv, "/api/restore/table").await;
}

#[tokio::test]
async fn route_api_foreign_family() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/foreign/localize").await;
    post_routed(&srv, "/api/foreign/copy").await;
    post_routed(&srv, "/api/foreign/query").await;
    get_ok(&srv, "/api/foreign/stats").await;
    post_routed(&srv, "/api/foreign/register").await;
    post_routed(&srv, "/api/foreign/unregister").await;
    post_routed(&srv, "/api/foreign/test").await;
    // PUT /api/foreign/register（更新外部源，datafusion-integration 门）
    let (status, body) = dispatch(
        req(Method::PUT, "/api/foreign/register", Some("{}".to_string())),
        &srv,
    )
    .await;
    assert_routed(status, &body, "PUT /api/foreign/register");
}

#[tokio::test]
async fn route_api_mapping_templates_family() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/mapping/templates").await;
    post_routed(&srv, "/api/mapping/templates/save").await;
    let (status, body) = dispatch(
        req(Method::GET, "/api/mapping/templates/load", None),
        &srv,
    )
    .await;
    assert_routed(status, &body, "GET /api/mapping/templates/load");
    let (status, body) = dispatch(
        req(Method::DELETE, "/api/mapping/templates/delete", None),
        &srv,
    )
    .await;
    assert_routed(status, &body, "DELETE /api/mapping/templates/delete");
    post_routed(&srv, "/api/mapping/templates/use").await;
}

// ═══════════════════════════════════════════════════════════════════════
//  E. 其余：roles 写面 / transql / storage test / config reload
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn route_api_roles_create() {
    let (srv, _t) = make_server();
    // POST roles 空体 → handler 错误（路由可达；plan31 已测读面）
    post_routed(&srv, "/api/roles").await;
}

#[tokio::test]
async fn route_api_transql() {
    let (srv, _t) = make_server();
    get_ok(&srv, "/api/transql").await;
}

#[cfg(feature = "object-store")]
#[tokio::test]
async fn route_api_storage_test() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/storage/test").await;
}

#[tokio::test]
async fn route_api_config_reload() {
    let (srv, _t) = make_server();
    post_routed(&srv, "/api/config/reload").await;
}

// ═══════════════════════════════════════════════════════════════════════
//  F. 路由器负路径（对照面）：幽灵路径必须落 404 兜底
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn route_unknown_api_path_falls_to_404() {
    let (srv, _t) = make_server();
    let (status, body) =
        dispatch(req(Method::GET, "/api/no_such_endpoint", None), &srv).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        body.get("available_endpoints").is_some(),
        "幽灵路径应落路由器 404 兜底（与 handler 语义 404 区分）"
    );
}

/// 认证门：配置 api_key 后无凭证访问 /api/* → 401（路由面安全门）
#[tokio::test]
async fn route_api_auth_gate_401() {
    let temp = tempfile::TempDir::new().unwrap();
    let db = PksDb::open_path(&temp.path().join("t.db")).unwrap();
    let srv = McpServer::new(db);

    let sessions = SessionManager::new();
    let limiter = pks_db::protocol::RateLimiter::new(pks_db::protocol::RateLimitConfig::default());
    let auth_sessions = pks_db::auth::session::SessionStore::new(3600, 100);
    #[cfg(feature = "crypto-gm")]
    let sm9_auth: Option<std::sync::Arc<pks_db::auth::Sm9Authenticator>> = None;
    #[cfg(not(feature = "crypto-gm"))]
    let sm9_auth: Option<()> = None;

    let resp = handle_request(
        req(Method::GET, "/api/info", None),
        &srv,
        &sessions,
        &Some("secret-key-123".to_string()),
        &limiter,
        "127.0.0.1:0",
        &auth_sessions,
        &sm9_auth,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "有 api_key 配置时无凭证 /api 访问必须 401");
}
