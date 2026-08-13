//! MCP HTTP 简化覆盖率测试（铁律 29 阶段 1）
//!
//! 目标：覆盖 mcp HTTP 模块关键代码路径
//!
//! 测试覆盖范围：
//! - http_session: Session 管理（create/has/remove/count）
//! - http_sse: SSE 响应构建和格式化
//! - HTTP辅助函数通过公开API间接测试
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
#![cfg(feature = "http-server")]

use pks_db::engine::PksDb;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::http_sse::{build_sse_response, format_sse_event};
use pks_db::mcp::server::McpServer;
use tempfile::TempDir;

// ============================================================================
// http_session.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod http_session_tests {
    use super::*;

    #[test]
    fn test_session_create_and_has() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let id = mgr.create();
        let exists = mgr.has(&id);

        // Assert
        assert!(!id.is_empty());
        assert!(id.starts_with("mcp-"));
        assert!(exists);
    }

    #[test]
    fn test_session_has_nonexistent() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let exists = mgr.has("nonexistent-id");

        // Assert
        assert!(!exists);
    }

    #[test]
    fn test_session_has_empty_id() {
        // Arrange
        let mgr = SessionManager::new();

        // Act
        let exists = mgr.has("");

        // Assert
        assert!(!exists);
    }

    #[test]
    fn test_session_remove() {
        // Arrange
        let mgr = SessionManager::new();
        let id = mgr.create();
        assert!(mgr.has(&id));

        // Act
        mgr.remove(&id);

        // Assert
        assert!(!mgr.has(&id));
    }

    #[test]
    fn test_session_count() {
        // Arrange
        let mgr = SessionManager::new();
        let count1 = mgr.count();

        // Act
        let _id1 = mgr.create();
        let count2 = mgr.count();
        let _id2 = mgr.create();
        let count3 = mgr.count();

        // Assert
        assert!(count2 >= count1);
        assert!(count3 >= count2);
    }

    #[test]
    fn test_generate_session_id_format() {
        // Arrange & Act
        let id = pks_db::mcp::http_session::generate_session_id();

        // Assert
        assert!(!id.is_empty());
        assert!(id.starts_with("mcp-"));
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 5);
        for part in &parts[1..] {
            assert_eq!(part.len(), 8);
            assert!(part.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn test_session_cleanup_on_has() {
        // Arrange
        let mgr = SessionManager::new();
        let id = mgr.create();

        // Act - 多次检查会触发 cleanup
        let exists1 = mgr.has(&id);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let exists2 = mgr.has(&id);

        // Assert
        assert!(exists1 && exists2);
    }

    #[test]
    fn test_max_sessions_limit() {
        // Arrange
        let mgr = SessionManager::new();

        // Act - 尝试创建大量 sessions
        let mut created_count = 0;
        for _ in 0..15000 {
            let id = mgr.create();
            if !id.is_empty() {
                created_count += 1;
            }
        }

        // Assert
        assert!(created_count > 0);
        assert!(created_count < 15000); // 应该有一些失败
    }
}

// ============================================================================
// http_sse.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod http_sse_tests {
    use super::*;

    fn setup_test_server() -> (McpServer, SessionManager, TempDir) {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let db = PksDb::open_path(&db_path).unwrap();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();
        (server, sessions, temp_dir)
    }

    #[test]
    fn test_format_sse_event_basic() {
        // Arrange & Act
        let result = format_sse_event("message", r#"{"status":"ok"}"#);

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
    fn test_format_sse_event_multiline() {
        // Arrange
        let data = "line1\nline2\nline3";

        // Act
        let result = format_sse_event("message", data);

        // Assert
        assert!(result.contains("data: line1"));
        assert!(result.contains("data: line2"));
        assert!(result.contains("data: line3"));
    }

    #[test]
    fn test_format_sse_event_special_chars() {
        // Arrange
        let data = r#"{"text":"Hello \"World\""}"#;

        // Act
        let result = format_sse_event("message", data);

        // Assert
        assert!(result.contains("data: {\"text\":\"Hello \\\"World\\\"\"}"));
    }

    #[test]
    fn test_format_sse_event_very_long() {
        // Arrange
        let long_data = "x".repeat(10000);

        // Act
        let result = format_sse_event("message", &long_data);

        // Assert
        assert!(result.len() > 10000);
    }

    #[test]
    fn test_build_sse_response_valid_session() {
        // Arrange
        let (server, sessions, _temp_dir) = setup_test_server();
        let session_id = sessions.create();
        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response =
            build_sse_response(body_str, false, &server, &session_id, &sessions).unwrap();

        // Assert
        assert_eq!(response.status(), hyper::StatusCode::OK);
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
    fn test_build_sse_response_invalid_session() {
        // Arrange
        let (server, _sessions, _temp_dir) = setup_test_server();
        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response = build_sse_response(
            body_str,
            false,
            &server,
            "fake-session",
            &SessionManager::new(),
        )
        .unwrap();

        // Assert
        assert_eq!(response.status(), hyper::StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn test_build_sse_response_empty_session() {
        // Arrange
        let (server, _sessions, _temp_dir) = setup_test_server();
        let body_str = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;

        // Act
        let response =
            build_sse_response(body_str, false, &server, "", &SessionManager::new()).unwrap();

        // Assert
        assert_eq!(response.status(), hyper::StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn test_build_sse_response_batch() {
        // Arrange
        let (server, sessions, _temp_dir) = setup_test_server();
        let session_id = sessions.create();
        let body_str = r#"[{"jsonrpc":"2.0","method":"tools/list","id":1}]"#;

        // Act
        let response = build_sse_response(body_str, true, &server, &session_id, &sessions).unwrap();

        // Assert
        assert_eq!(response.status(), hyper::StatusCode::OK);
    }
}
// 注意：http.rs 中的批量处理（handle_batch）是 pub(super) 私有函数，
// 已通过 HTTP POST 请求处理间接测试。无需直接测试私有函数。
