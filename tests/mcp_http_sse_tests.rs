//! MCP HTTP SSE 覆盖率测试
//!
//! 测试目标：覆盖 HTTP SSE 模块所有代码路径
//! 覆盖范围：
//!   （build_sse_response 已随 http_sse 收割删除，对应测试段移除）
//!   - format_sse_event 边界情况
//!   - Session 管理功能
//!   - 错误处理路径
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言
#![cfg(feature = "http-server")]

use hyper::StatusCode;
use pks_db::engine::PksDb;
use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::http_helpers::format_sse_event; // 已迁移；build_sse_response 随 http_sse 收割删除
use pks_db::mcp::server::McpServer;
use tempfile::TempDir;

/// 创建测试数据库实例
fn setup_test_db() -> (PksDb, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).unwrap();
    (db, temp_dir)
}

/// 创建 MCP Server 实例
fn setup_server() -> McpServer {
    let (db, _temp_dir) = setup_test_db();
    McpServer::new(db)
}

#[cfg(test)]
mod format_sse_event_tests {
    use super::*;

    /// 测试：基本 SSE 事件格式化
    #[test]
    fn test_format_sse_event_basic() {
        let event = "message";
        let data = r#"{"status":"ok"}"#;

        let result = format_sse_event(event, data);

        assert!(result.contains("event: message"), "应包含 event 行");
        assert!(
            result.contains("data: {\"status\":\"ok\"}"),
            "应包含 data 行"
        );
        assert!(result.ends_with("\n\n"), "应以双换行结束");
    }

    /// 测试：空 event 类型
    #[test]
    fn test_format_sse_event_empty_event() {
        let result = format_sse_event("", "data");

        assert!(result.contains("event: "), "应包含空 event 行");
        assert!(result.contains("data: data"), "应包含 data 行");
    }

    /// 测试：空 data
    #[test]
    fn test_format_sse_event_empty_data() {
        let result = format_sse_event("message", "");

        assert!(result.contains("event: message"), "应包含 event 行");
        assert!(
            result.contains("data: "),
            "空 data 应生成 data: 后跟空字符串"
        );
    }

    /// 测试：多行 data
    #[test]
    fn test_format_sse_event_multiline_data() {
        let data = "line1\nline2\nline3";
        let result = format_sse_event("message", data);

        assert!(result.contains("event: message"), "应包含 event 行");
        assert!(result.contains("data: line1"), "第一行应加 data: 前缀");
        assert!(result.contains("data: line2"), "第二行应加 data: 前缀");
        assert!(result.contains("data: line3"), "第三行应加 data: 前缀");
    }

    /// 测试：包含特殊字符的 data
    #[test]
    fn test_format_sse_event_special_characters() {
        let data = r#"{"text":"Hello \"World\""}"#;
        let result = format_sse_event("message", data);

        assert!(
            result.contains("data: {\"text\":\"Hello \\\"World\\\"\"}"),
            "应正确转义引号"
        );
    }

    /// 测试：非常长的 data
    #[test]
    fn test_format_sse_event_very_long_data() {
        let long_data = "x".repeat(10000);
        let result = format_sse_event("message", &long_data);

        assert!(
            result.contains(&format!("data: {}", long_data)),
            "应正确处理长 data"
        );
    }

    /// 测试：包含换行符的复杂 JSON
    #[test]
    fn test_format_sse_event_complex_json() {
        let data = r#"{"users":[
    {"name":"Alice","age":30},
    {"name":"Bob","age":25}
]}"#;
        let result = format_sse_event("message", data);

        // 验证每一行都有 data: 前缀
        let lines: Vec<&str> = result.split('\n').collect();
        let data_lines: Vec<&str> = lines
            .iter()
            .filter(|line| line.starts_with("data:"))
            .cloned()
            .collect();

        assert!(data_lines.len() > 1, "多行 JSON 应生成多个 data: 行");
        assert!(result.contains("data: {\"users\":["), "第一行应正确");
        assert!(
            result.contains("data:     {\"name\":\"Alice\""),
            "嵌套行应正确"
        );
    }
}

#[cfg(test)]
mod session_manager_tests {
    use super::*;

    /// 测试：生成 session ID
    #[test]
    fn test_generate_session_id() {
        let session_mgr = SessionManager::new();

        let session_id1 = session_mgr.create();
        let session_id2 = session_mgr.create();

        assert!(!session_id1.is_empty(), "session ID 不应为空");
        assert!(!session_id2.is_empty(), "session ID 不应为空");
        assert_ne!(session_id1, session_id2, "每次生成应返回不同的 ID");
    }

    /// 测试：验证有效 session
    #[test]
    fn test_has_valid_session() {
        let session_mgr = SessionManager::new();

        let session_id = session_mgr.create();

        assert!(session_mgr.has(&session_id), "新生成的 session 应有效");
    }

    /// 测试：验证无效 session
    #[test]
    fn test_has_invalid_session() {
        let session_mgr = SessionManager::new();

        assert!(
            !session_mgr.has("invalid_session"),
            "无效 session 应返回 false"
        );
        assert!(!session_mgr.has(""), "空 session 应返回 false");
    }

    /// 测试：验证大小写敏感
    #[test]
    fn test_session_id_case_sensitive() {
        let session_mgr = SessionManager::new();

        let session_id = session_mgr.create();
        let uppercase_id = session_id.to_uppercase();

        assert!(!session_mgr.has(&uppercase_id), "session ID 应大小写敏感");
    }

    /// 测试：session ID 格式
    #[test]
    fn test_session_id_format() {
        let session_mgr = SessionManager::new();

        let session_id = session_mgr.create();

        // 验证 session ID 格式（假设为 mcp- 前缀 + hex 字符串）
        assert!(
            session_id.starts_with("mcp-") || session_id.len() >= 10,
            "session ID 应有有效格式"
        );
    }

    /// 测试：多个 session 管理
    #[test]
    fn test_multiple_sessions() {
        let session_mgr = SessionManager::new();

        let session1 = session_mgr.create();
        let session2 = session_mgr.create();
        let session3 = session_mgr.create();

        assert!(session_mgr.has(&session1), "session1 应有效");
        assert!(session_mgr.has(&session2), "session2 应有效");
        assert!(session_mgr.has(&session3), "session3 应有效");
    }
}
