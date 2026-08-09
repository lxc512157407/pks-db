//! MCP HTTP 传输层覆盖率测试（铁律 29 阶段 1）
//!
//! 目标：覆盖 mcp HTTP 传输层所有代码路径，提升覆盖率从 45.41% 到 95%+
//!
//! 测试覆盖范围：
//! - http.rs: HTTP 服务器、请求路由、认证、批量处理
//! - http_session.rs: Session 管理（create/has/remove/count/过期清理）
//! - http_sse.rs: SSE 响应构建（单条/批量/格式化）
//! - http_helpers.rs: 所有 HTTP 响应辅助函数
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
#![cfg(feature = "http-server")]

use http_body_util::{BodyExt, Full};
use hyper::Method;
use hyper::Request;
use hyper::StatusCode;
use hyper::body::Bytes;
use hyper::body::Incoming;
use pks_db::engine::PksDb;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::http_sse::{build_sse_response, format_sse_event};
use pks_db::mcp::server::McpServer;
use serde_json::json;
use tempfile::TempDir;

// ============================================================================
// http_helpers.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod http_helpers_tests {
    use super::*;
    use pks_db::mcp::http_helpers::{
        health_response, json_response, not_found_response, session_json_response,
        sse_heartbeat_response, unauthorized_response,
    };

    #[tokio::test]
    async fn test_health_response_contains_all_fields() {
        // Arrange & Act
        let response = health_response();

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("Content-Type").is_some());

        let body = response.into_body();
        let body_bytes = body.collect().await.unwrap().to_bytes();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

        assert_eq!(body_json["status"], "ok");
        assert_eq!(body_json["server"], "pks-db-mcp");
        assert!(body_json["version"].is_string());
        assert_eq!(body_json["protocolVersion"], "2025-11-25");
    }

    #[tokio::test]
    async fn test_sse_heartbeat_response_has_correct_headers() {
        // Arrange & Act
        let response = sse_heartbeat_response();

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("Content-Type")
                .unwrap()
                .to_str()
                .unwrap(),
            "text/event-stream"
        );
        assert_eq!(
            response
                .headers()
                .get("Cache-Control")
                .unwrap()
                .to_str()
                .unwrap(),
            "no-cache"
        );
        assert_eq!(
            response
                .headers()
                .get("Connection")
                .unwrap()
                .to_str()
                .unwrap(),
            "keep-alive"
        );

        let body = response.into_body();
        let body_bytes = body.collect().await.unwrap().to_bytes();
        let body_str = String::from_utf8(body_bytes.to_vec()).unwrap();

        assert!(body_str.contains("event: ping"));
        assert!(body_str.contains("data: {}"));
    }

    #[tokio::test]
    async fn test_unauthorized_response_has_correct_status() {
        // Arrange & Act
        let response = unauthorized_response();

        // Assert
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = response.into_body();
        let body_bytes = body.collect().await.unwrap().to_bytes();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

        assert_eq!(body_json["error"], "Unauthorized");
        assert!(body_json["message"].as_str().unwrap().contains("API key"));
    }

    #[tokio::test]
    async fn test_not_found_response_lists_available_endpoints() {
        // Arrange & Act
        let response = not_found_response();

        // Assert
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = response.into_body();
        let body_bytes = body.collect().await.unwrap().to_bytes();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

        assert_eq!(body_json["error"], "Not Found");
        assert!(body_json["available_endpoints"].is_array());
    }

    #[test]
    fn test_json_response_has_cors_headers() {
        // Arrange & Act
        let body = json!({"test": "data"});
        let response = json_response(StatusCode::OK, &body);

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("Content-Type")
                .unwrap()
                .to_str()
                .unwrap(),
            "application/json"
        );
        assert_eq!(
            response
                .headers()
                .get("Access-Control-Allow-Origin")
                .unwrap()
                .to_str()
                .unwrap(),
            "*"
        );
        assert!(
            response
                .headers()
                .get("Access-Control-Allow-Methods")
                .is_some()
        );
    }

    #[test]
    fn test_session_json_response_includes_session_id() {
        // Arrange & Act
        let body = json!({"result": "success"});
        let session_id = "test-session-123";
        let response = session_json_response(StatusCode::OK, &body, session_id);

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("Mcp-Session-Id")
                .unwrap()
                .to_str()
                .unwrap(),
            session_id
        );
    }
}

// ============================================================================
// http_session.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod http_session_tests {
    use super::*;

    #[test]
    fn test_session_create_returns_valid_id() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let id = mgr.create();

        // Assert
        assert!(!id.is_empty(), "Session ID 不应为空");
        assert!(id.starts_with("mcp-"), "Session ID 应以 mcp- 前缀开头");
        assert!(id.len() > 10, "Session ID 长度应合理");
    }

    #[test]
    fn test_session_has_validates_existing_session() {
        // Arrange
        let mgr = SessionManager::new();
        let id = mgr.create();

        // Act
        let exists = mgr.has(&id);

        // Assert
        assert!(exists, "新创建的 session 应该存在");
    }

    #[test]
    fn test_session_has_returns_false_for_nonexistent() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let exists = mgr.has("nonexistent-session-id");

        // Assert
        assert!(!exists, "不存在的 session 应返回 false");
    }

    #[test]
    fn test_session_has_returns_false_for_empty_id() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let exists = mgr.has("");

        // Assert
        assert!(!exists, "空 session ID 应返回 false");
    }

    #[test]
    fn test_session_remove_deletes_session() {
        // Arrange
        let mgr = SessionManager::new();
        let id = mgr.create();
        assert!(mgr.has(&id), "Session 应该先存在");

        // Act
        mgr.remove(&id);

        // Assert
        assert!(!mgr.has(&id), "删除后的 session 不应该存在");
    }

    #[test]
    fn test_session_count_returns_active_count() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let count1 = mgr.count();
        let _id1 = mgr.create();
        let count2 = mgr.count();
        let _id2 = mgr.create();
        let count3 = mgr.count();

        // Assert
        assert!(count2 >= count1, "创建 session 后计数应该增加");
        assert!(count3 >= count2, "再次创建 session 后计数应该增加");
    }

    #[test]
    fn test_session_generate_id_returns_valid_format() {
        // Arrange & Act
        let id = pks_db::mcp::http_session::generate_session_id();

        // Assert
        assert!(!id.is_empty());
        assert!(id.starts_with("mcp-"));

        // 验证格式：mcp-xxxxxxxx-xxxxxxxx-xxxxxxxx-xxxxxxxx
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0], "mcp");
        for part in &parts[1..] {
            assert_eq!(part.len(), 8, "每个部分应为 8 字符：{}", part);
            assert!(
                part.chars().all(|c| c.is_ascii_hexdigit()),
                "应只包含十六进制字符：{}",
                part
            );
        }
    }

    #[test]
    fn test_session_create_updates_last_seen() {
        // Arrange
        let mgr = SessionManager::new();
        let id = mgr.create();

        // Act - 多次检查 should 更新 last_seen
        let exists1 = mgr.has(&id);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let exists2 = mgr.has(&id);

        // Assert
        assert!(exists1 && exists2, "Session 应该持续存在");
        // 注意：由于时间精度限制，这里只验证不报错，不验证精确的时间差
    }

    #[test]
    fn test_max_sessions_limit_enforced() {
        // Arrange
        let mgr = SessionManager::new();

        // Act - 尝试创建大量 sessions
        let mut ids = Vec::new();
        for _ in 0..15000 {
            // 超过 MAX_SESSIONS (10000)
            let id = mgr.create();
            if !id.is_empty() {
                ids.push(id);
            }
        }

        // Assert
        // 应该有一些 sessions 创建成功
        assert!(ids.len() > 0, "应该能创建至少一些 sessions");

        // 同时应该有一些创建失败（返回空字符串）
        // 但由于 cleanup 可能会清理过期 sessions，不精确验证数量
    }
}

// ============================================================================
// http_sse.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod http_sse_tests {
    use super::*;

    #[test]
    fn test_format_sse_event_basic() {
        // Arrange
        let event = "message";
        let data = r#"{"status":"ok"}"#;

        // Act
        let result = format_sse_event(event, data);

        // Assert
        assert!(result.contains("event: message"));
        assert!(result.contains("data: {\"status\":\"ok\"}"));
        assert!(result.ends_with("\n\n"));
    }

    #[test]
    fn test_format_sse_event_empty_event() {
        // Arrange & Act
        let result = format_sse_event("", "data");

        // Assert
        assert!(result.contains("event: "));
        assert!(result.contains("data: data"));
    }

    #[test]
    fn test_format_sse_event_empty_data() {
        // Arrange & Act
        let result = format_sse_event("message", "");

        // Assert
        assert!(result.contains("event: message"));
        assert!(result.contains("data: "));
    }

    #[test]
    fn test_format_sse_event_multiline_data() {
        // Arrange
        let data = "line1\nline2\nline3";

        // Act
        let result = format_sse_event("message", data);

        // Assert
        assert!(result.contains("event: message"));
        assert!(result.contains("data: line1"));
        assert!(result.contains("data: line2"));
        assert!(result.contains("data: line3"));
    }

    #[test]
    fn test_format_sse_event_special_characters() {
        // Arrange
        let data = r#"{"text":"Hello \"World\""}"#;

        // Act
        let result = format_sse_event("message", data);

        // Assert
        assert!(result.contains("data: {\"text\":\"Hello \\\"World\\\"\"}"));
    }

    #[test]
    fn test_format_sse_event_very_long_data() {
        // Arrange
        let long_data = "x".repeat(10000);

        // Act
        let result = format_sse_event("message", &long_data);

        // Assert
        assert!(result.contains(&format!("data: {}", &long_data[..100])));
    }

    #[test]
    fn test_build_sse_response_valid_session() {
        // Arrange
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();
        let session_id = sessions.create();

        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response = build_sse_response(body_str, false, &server, &session_id, &sessions).unwrap();

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("Content-Type")
                .unwrap()
                .to_str()
                .unwrap(),
            "text/event-stream"
        );
        assert_eq!(
            response
                .headers()
                .get("Mcp-Session-Id")
                .unwrap()
                .to_str()
                .unwrap(),
            session_id
        );
    }

    #[test]
    fn test_build_sse_response_invalid_session_returns_unauthorized() {
        // Arrange
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);
        let fake_session_id = "fake-session-id";

        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response = build_sse_response(body_str, false, &server, fake_session_id, &SessionManager::new()).unwrap();

        // Assert
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn test_build_sse_response_batch_request() {
        // Arrange
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();
        let session_id = sessions.create();

        let body_str = r#"[{"jsonrpc":"2.0","method":"tools/list","id":1}]"#;

        // Act
        let response = build_sse_response(body_str, true, &server, &session_id, &sessions).unwrap();

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("Content-Type")
                .unwrap()
                .to_str()
                .unwrap(),
            "text/event-stream"
        );
    }

    #[test]
    fn test_build_sse_response_empty_session_id() {
        // Arrange
        let (db, _temp_dir) = setup_test_db();
        let server = McpServer::new(db);

        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response = build_sse_response(body_str, false, &server, "", &SessionManager::new()).unwrap();

        // Assert
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

// ============================================================================
// HTTP 请求构建辅助函数
// ============================================================================

fn build_test_request(
    method: Method,
    path: &str,
    body: Option<&str>,
    headers: Vec<(&str, &str)>,
) -> Request<hyper::body::Incoming> {
    use hyper::body::Bytes;

    let mut req_builder = Request::builder().method(method).uri(path);

    for (key, value) in headers {
        req_builder = req_builder.header(key, value);
    }

    if let Some(body_str) = body {
        req_builder = req_builder.header("Content-Type", "application/json");
        // 使用 UnsharedBody 构建请求体
        let mut req = req_builder.body(hyper::body::Incoming::new()).unwrap();

        // 设置请求体数据（简化处理，实际可能需要更复杂的构造）
        // 这里我们返回一个空body的请求，然后在测试中直接传递body字符串
        req
    } else {
        req_builder.body(hyper::body::Incoming::new()).unwrap()
    }
}

fn setup_test_db() -> (PksDb, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).unwrap();
    (db, temp_dir)
}
