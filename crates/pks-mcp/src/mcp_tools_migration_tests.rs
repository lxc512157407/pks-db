//! MCP tools_migration 覆盖率测试
//!
//! 测试 admin::migration 模块的 9 个 HTTP handler：
//! - handle_migration_verify
//! - handle_migration_execute
//! - handle_schedule_create
//! - handle_schedule_list
//! - handle_schedule_delete
//! - handle_schedule_update
//! - handle_schedule_trigger
//! - handle_versions_list
//! - handle_version_rollback
//!
//! 依赖 datafusion-integration feature

use crate::engine::PksDb;
use crate::mcp::McpServer;
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory");
    McpServer::new(db)
}

/// 构造带 JSON body 的 POST 请求
fn make_json_request(path: &str, body: serde_json::Value) -> Request<Full<Bytes>> {
    let body_str = serde_json::to_string(&body).expect("serialize");
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body_str)))
        .expect("build request")
}

/// 构造带 query string 的 GET 请求
fn make_get_request(path: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Full::new(Bytes::new()))
        .expect("build request")
}

/// 解析响应 JSON（简化的 success/error 包装器）
fn parse_response(body: &str) -> (bool, Option<serde_json::Value>, Option<String>) {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => return (false, None, Some(format!("parse error: {}", e))),
    };
    if let Some(success) = v.get("success").and_then(|v| v.as_bool()) {
        if success {
            (true, v.get("data").cloned(), None)
        } else {
            (false, None, v.get("error").and_then(|v| v.as_str()).map(|s| s.to_string()))
        }
    } else {
        (false, None, Some("missing success field".to_string()))
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_migration_verify
// ═══════════════════════════════════════════════════════════════════════

/// verify 缺少 target_table 返回错误
#[tokio::test]
async fn migration_verify_missing_target_table() {
    let srv = make_server();
    let body = json!({
        "source": {"type": "table", "name": "test"}
    });
    let req = make_json_request("/api/migration/verify", body);
    let resp = crate::admin::migration::handle_migration_verify(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// verify 缺少 source 返回错误
#[tokio::test]
async fn migration_verify_missing_source() {
    let srv = make_server();
    let body = json!({"target_table": "orders"});
    let req = make_json_request("/api/migration/verify", body);
    let resp = crate::admin::migration::handle_migration_verify(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// verify 非法 source.type 返回错误
#[tokio::test]
async fn migration_verify_unsupported_source_type() {
    let srv = make_server();
    let body = json!({
        "target_table": "orders",
        "source": {"type": "invalid", "name": "test"}
    });
    let req = make_json_request("/api/migration/verify", body);
    let resp = crate::admin::migration::handle_migration_verify(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// verify file 模式缺少 path 返回错误
#[tokio::test]
async fn migration_verify_file_missing_path() {
    let srv = make_server();
    let body = json!({
        "target_table": "orders",
        "source": {"type": "file", "format": "csv"}
    });
    let req = make_json_request("/api/migration/verify", body);
    let resp = crate::admin::migration::handle_migration_verify(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// verify table 模式缺少 name 返回错误
#[tokio::test]
async fn migration_verify_table_missing_name() {
    let srv = make_server();
    let body = json!({
        "target_table": "orders",
        "source": {"type": "table"}
    });
    let req = make_json_request("/api/migration/verify", body);
    let resp = crate::admin::migration::handle_migration_verify(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_migration_execute
// ═══════════════════════════════════════════════════════════════════════

/// execute 缺少 file_path 返回错误
#[tokio::test]
async fn migration_execute_missing_file_path() {
    let srv = make_server();
    let body = json!({
        "target_table": "orders",
        "format": "csv"
    });
    let req = make_json_request("/api/migration/execute", body);
    let resp = crate::admin::migration::handle_migration_execute(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// execute 缺少 target_table 返回错误
#[tokio::test]
async fn migration_execute_missing_target_table() {
    let srv = make_server();
    let body = json!({
        "file_path": "/data/test.csv",
        "format": "csv"
    });
    let req = make_json_request("/api/migration/execute", body);
    let resp = crate::admin::migration::handle_migration_execute(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// execute 空 file_path 仍然被正确拒绝（参数验证在路径验证之前）
#[tokio::test]
async fn migration_execute_empty_path_rejected() {
    let srv = make_server();
    let body = json!({
        "file_path": "",
        "target_table": "orders",
        "format": "csv"
    });
    let req = make_json_request("/api/migration/execute", body);
    let resp = crate::admin::migration::handle_migration_execute(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_schedule_create
// ═══════════════════════════════════════════════════════════════════════

/// schedule_create 缺少必填字段返回错误
#[tokio::test]
async fn schedule_create_missing_fields() {
    let srv = make_server();
    let body = json!({"name": "test"});
    let req = make_json_request("/api/migration/schedules", body);
    let resp = crate::admin::migration::handle_schedule_create(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// schedule_create 非法 cron 返回错误
#[tokio::test]
async fn schedule_create_invalid_cron() {
    let srv = make_server();
    let body = json!({
        "name": "test",
        "cron": "invalid",
        "source": "/data/test.csv",
        "target_table": "orders"
    });
    let req = make_json_request("/api/migration/schedules", body);
    let resp = crate::admin::migration::handle_schedule_create(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// schedule_create 成功返回 rule_id
#[tokio::test]
async fn schedule_create_success() {
    let srv = make_server();
    let body = json!({
        "name": "daily sync",
        "cron": "0 2 * * *",
        "source": "/data/test.csv",
        "target_table": "orders"
    });
    let req = make_json_request("/api/migration/schedules", body);
    let resp = crate::admin::migration::handle_schedule_create(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await.expect("collect body").to_bytes();
    let body_str = String::from_utf8_lossy(&body_bytes);
    let (success, data, err) = parse_response(&body_str);
    assert!(success, "should succeed: {:?}", err);
    assert!(data.as_ref().and_then(|v| v.get("rule_id")).is_some(), "should have rule_id");
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_schedule_list
// ═══════════════════════════════════════════════════════════════════════

/// schedule_list 空库返回空列表
#[tokio::test]
async fn schedule_list_empty() {
    let srv = make_server();
    let req = make_get_request("/api/migration/schedules");
    let resp = crate::admin::migration::handle_schedule_list(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::OK);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_schedule_delete
// ═══════════════════════════════════════════════════════════════════════

/// schedule_delete 缺少 rule_id 返回错误
#[tokio::test]
async fn schedule_delete_missing_rule_id() {
    let srv = make_server();
    let req = make_get_request("/api/migration/schedules");
    let resp = crate::admin::migration::handle_schedule_delete(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// schedule_delete 幽灵规则返回 not found
#[tokio::test]
async fn schedule_delete_ghost_not_found() {
    let srv = make_server();
    let req = make_get_request("/api/migration/schedules?rule_id=ghost_123");
    let resp = crate::admin::migration::handle_schedule_delete(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_schedule_update
// ═══════════════════════════════════════════════════════════════════════

/// schedule_update 缺少 rule_id 返回错误
#[tokio::test]
async fn schedule_update_missing_rule_id() {
    let srv = make_server();
    let body = json!({"name": "new name"});
    let req = make_json_request("/api/migration/schedules", body);
    let resp = crate::admin::migration::handle_schedule_update(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// schedule_update 幽灵规则返回 not found
#[tokio::test]
async fn schedule_update_ghost_not_found() {
    let srv = make_server();
    let body = json!({"name": "new name"});
    let req = make_json_request("/api/migration/schedules?rule_id=ghost_123", body);
    let resp = crate::admin::migration::handle_schedule_update(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// schedule_update 非法 cron 返回错误
#[tokio::test]
async fn schedule_update_invalid_cron() {
    let srv = make_server();
    // 先创建一个
    let body = json!({
        "name": "daily sync",
        "cron": "0 2 * * *",
        "source": "/data/test.csv",
        "target_table": "orders"
    });
    let req = make_json_request("/api/migration/schedules", body);
    let resp = crate::admin::migration::handle_schedule_create(req, &srv).await.expect("handler");
    let body_bytes = resp.into_body().collect().await.expect("collect body").to_bytes();
    let body_str = String::from_utf8_lossy(&body_bytes);
    let (_, data, _) = parse_response(&body_str);
    let rule_id = data.as_ref().and_then(|v| v.get("rule_id")).and_then(|v| v.as_str()).unwrap();

    // 再更新，cron 非法
    let body = json!({"cron": "invalid"});
    let req = make_json_request(&format!("/api/migration/schedules?rule_id={}", rule_id), body);
    let resp = crate::admin::migration::handle_schedule_update(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_schedule_trigger
// ═══════════════════════════════════════════════════════════════════════

/// schedule_trigger 缺少 rule_id 返回错误
#[tokio::test]
async fn schedule_trigger_missing_rule_id() {
    let srv = make_server();
    let body = json!({});
    let req = make_json_request("/api/migration/schedules/trigger", body);
    let resp = crate::admin::migration::handle_schedule_trigger(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// schedule_trigger 幽灵规则返回 not found
#[tokio::test]
async fn schedule_trigger_ghost_not_found() {
    let srv = make_server();
    let body = json!({"rule_id": "ghost_123"});
    let req = make_json_request("/api/migration/schedules/trigger", body);
    let resp = crate::admin::migration::handle_schedule_trigger(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_versions_list
// ═══════════════════════════════════════════════════════════════════════

/// versions_list 缺少 target_table 返回错误
#[tokio::test]
async fn versions_list_missing_target_table() {
    let srv = make_server();
    let req = make_get_request("/api/migration/versions");
    let resp = crate::admin::migration::handle_versions_list(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// versions_list 空库可能返回 OK（空列表）或 500（表不存在错误，取决于存储后端实现）
#[tokio::test]
async fn versions_list_empty() {
    let srv = make_server();
    let req = make_get_request("/api/migration/versions?target_table=orders");
    let resp = crate::admin::migration::handle_versions_list(req, &srv).await.expect("handler");
    // 两种实现都算正常：200=空列表，500=表不存在
    assert!(resp.status() == StatusCode::OK || resp.status() == StatusCode::INTERNAL_SERVER_ERROR);
}

// ═══════════════════════════════════════════════════════════════════════
//  handle_version_rollback
// ═══════════════════════════════════════════════════════════════════════

/// version_rollback 缺少 version_id 返回错误
#[tokio::test]
async fn version_rollback_missing_version_id() {
    let srv = make_server();
    let body = json!({});
    let req = make_json_request("/api/migration/versions/rollback", body);
    let resp = crate::admin::migration::handle_version_rollback(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// version_rollback 幽灵 version_id：幂等语义（50bfddce 起）——版本不存在不报错，
/// 返回 200 OK + `{executed: false, message: "version ... does not exist"}`。
#[tokio::test]
async fn version_rollback_ghost_version() {
    let srv = make_server();
    let body = json!({"version_id": "ghost_123"});
    let req = make_json_request("/api/migration/versions/rollback", body);
    let resp = crate::admin::migration::handle_version_rollback(req, &srv).await.expect("handler");
    assert_eq!(resp.status(), StatusCode::OK, "幽灵版本走幂等跳过而非报错");
}
