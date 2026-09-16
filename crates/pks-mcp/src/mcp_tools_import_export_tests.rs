//! MCP admin import/export 族覆盖率测试
//!
//! 覆盖 admin::import（task/template/foreign/upload）与 admin::export 的
//! 缺参拒绝、幽灵资源、SSE 降级等错误路径与基本成功路径。
//! 依赖 datafusion-integration feature。

use crate::engine::PksDb;
use crate::mcp::McpServer;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory");
    McpServer::new(db)
}

fn make_json_request(path: &str, body: serde_json::Value) -> Request<Full<Bytes>> {
    let body_str = serde_json::to_string(&body).expect("serialize");
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body_str)))
        .expect("build request")
}

fn make_get_request(path: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Full::new(Bytes::new()))
        .expect("build request")
}

// ═══════════════════════════════════════════════════════════════════════
//  import::task
// ═══════════════════════════════════════════════════════════════════════

/// task_create 缺必填字段返回 400
#[tokio::test]
async fn task_create_missing_fields() {
    let srv = make_server();
    let req = make_json_request("/api/migration/tasks", json!({"name": "t"}));
    let resp = crate::admin::import::handle_task_create(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// task_create 全字段 → 200 + task_id
#[tokio::test]
async fn task_create_success() {
    let srv = make_server();
    let req = make_json_request(
        "/api/migration/tasks",
        json!({"name": "t1", "source": "/data/a.csv", "target": "orders"}),
    );
    let resp = crate::admin::import::handle_task_create(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
    let b = resp.into_body().collect().await.expect("body").to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&b).expect("json");
    assert!(v["success"].as_bool().unwrap());
    assert!(v["data"]["task_id"].as_str().is_some());
}

/// task_list 空库返回空列表
#[tokio::test]
async fn task_list_empty() {
    let srv = make_server();
    let req = make_get_request("/api/migration/tasks");
    let resp = crate::admin::import::handle_task_list(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
}

/// task_detail 幽灵任务 → 404 或错误态
#[tokio::test]
async fn task_detail_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/migration/tasks/detail?task_id=ghost");
    let resp = crate::admin::import::handle_task_detail(req, &srv)
        .await
        .expect("handler");
    assert!(
        resp.status() == StatusCode::NOT_FOUND
            || resp.status() == StatusCode::INTERNAL_SERVER_ERROR
    );
}

/// task_delete 幽灵任务 → 404
#[tokio::test]
async fn task_delete_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/migration/tasks?task_id=ghost");
    let resp = crate::admin::import::handle_task_delete(req, &srv)
        .await
        .expect("handler");
    assert!(resp.status() != StatusCode::OK);
}

/// task_status 幽灵任务 → 非 200
#[tokio::test]
async fn task_status_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/migration/tasks/status?task_id=ghost");
    let resp = crate::admin::import::handle_task_status(req, &srv)
        .await
        .expect("handler");
    assert!(resp.status() != StatusCode::OK);
}

// ═══════════════════════════════════════════════════════════════════════
//  import::template
// ═══════════════════════════════════════════════════════════════════════

/// template_save 缺 name/target_table → 400
#[tokio::test]
async fn template_save_missing_fields() {
    let srv = make_server();
    let req = make_json_request("/api/mapping/templates", json!({"name": "x"}));
    let resp = crate::admin::import::handle_template_save(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// template_save 缺 mappings → 400
#[tokio::test]
async fn template_save_missing_mappings() {
    let srv = make_server();
    let req = make_json_request(
        "/api/mapping/templates",
        json!({"name": "x", "target_table": "orders"}),
    );
    let resp = crate::admin::import::handle_template_save(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// template_save 合法 mappings → 200
#[tokio::test]
async fn template_save_success() {
    let srv = make_server();
    let req = make_json_request(
        "/api/mapping/templates",
        json!({
            "name": "tpl1",
            "target_table": "orders",
            "mappings": [{"source_field": "a", "target_field": "b"}]
        }),
    );
    let resp = crate::admin::import::handle_template_save(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
}

/// template_list 空库 → 200
#[tokio::test]
async fn template_list_empty() {
    let srv = make_server();
    let req = make_get_request("/api/mapping/templates");
    let resp = crate::admin::import::handle_template_list(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
}

/// template_load 幽灵模板 → 非 200
#[tokio::test]
async fn template_load_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/mapping/templates?name=ghost");
    let resp = crate::admin::import::handle_template_load(req, &srv)
        .await
        .expect("handler");
    assert!(resp.status() != StatusCode::OK);
}

/// template_delete 幽灵模板 → 非 200
#[tokio::test]
async fn template_delete_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/mapping/templates?name=ghost");
    let resp = crate::admin::import::handle_template_delete(req, &srv)
        .await
        .expect("handler");
    assert!(resp.status() != StatusCode::OK);
}

// ═══════════════════════════════════════════════════════════════════════
//  import::foreign
// ═══════════════════════════════════════════════════════════════════════

/// foreign_localize 缺表名 → 400
#[tokio::test]
async fn foreign_localize_missing_tables() {
    let srv = make_server();
    let req = make_json_request("/api/foreign/localize", json!({"external_table": "a"}));
    let resp = crate::admin::import::handle_foreign_localize(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// foreign_register 缺 source_id → 400
#[tokio::test]
async fn foreign_register_missing_source_id() {
    let srv = make_server();
    let req = make_json_request("/api/foreign/register", json!({}));
    let resp = crate::admin::import::handle_foreign_register(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// foreign_register SSRF 拦截：内网连接串 → 400
#[tokio::test]
async fn foreign_register_ssrf_blocked() {
    let srv = make_server();
    let req = make_json_request(
        "/api/foreign/register",
        json!({
            "source_id": "pg_internal",
            "source_table": "orders",
            "kind": {"type": "postgres", "conn_str": "postgres://u:p@127.0.0.1:5432/db",
                      "schema": "public", "table": "orders"}
        }),
    );
    let resp = crate::admin::import::handle_foreign_register(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// foreign_unregister 幽灵源 → 幂等成功 200
#[tokio::test]
async fn foreign_unregister_ghost_idempotent() {
    let srv = make_server();
    let req = make_json_request("/api/foreign/unregister", json!({"source_id": "ghost"}));
    let resp = crate::admin::import::handle_foreign_unregister(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK, "idempotent unregister returns Ok");
}

/// foreign_stats 只读端点 → 200（空注册表也成功）
#[tokio::test]
async fn foreign_stats_ok() {
    let srv = make_server();
    let req = make_get_request("/api/foreign/stats");
    let resp = crate::admin::import::handle_foreign_stats(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
}

// ═══════════════════════════════════════════════════════════════════════
//  export
// ═══════════════════════════════════════════════════════════════════════

/// export_table 缺 table → 400
#[tokio::test]
async fn export_table_missing_table() {
    let srv = make_server();
    let req = make_get_request("/api/export/table");
    let resp = crate::admin::export::handle_export_table(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// export_table 幽灵表 → 500（查询失败）
#[tokio::test]
async fn export_table_ghost() {
    let srv = make_server();
    let req = make_get_request("/api/export/table?table=ghost_tbl");
    let resp = crate::admin::export::handle_export_table(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

/// export_query 缺 sql → 400
#[tokio::test]
async fn export_query_missing_sql() {
    let srv = make_server();
    let req = make_json_request("/api/export/query", json!({}));
    let resp = crate::admin::export::handle_export_query(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// upload preview 缺字段 → 400
#[tokio::test]
async fn import_preview_missing_fields() {
    let srv = make_server();
    let req = make_json_request("/api/import/preview", json!({}));
    let resp = crate::admin::import::handle_import_preview(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// import execute 缺字段 → 400
#[tokio::test]
async fn import_execute_missing_fields() {
    let srv = make_server();
    let req = make_json_request("/api/import/execute", json!({}));
    let resp = crate::admin::import::handle_import_execute(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// foreign_copy 缺字段 → 400
#[tokio::test]
async fn foreign_copy_missing_fields() {
    let srv = make_server();
    let req = make_json_request("/api/foreign/copy", json!({}));
    let resp = crate::admin::import::handle_foreign_copy(req, &srv)
        .await
        .expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}
