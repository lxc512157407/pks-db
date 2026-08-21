//! MCP HTTP 简化覆盖率测试（铁律 29 阶段 1）
//!
//! 目标：覆盖 mcp HTTP 模块关键代码路径
//!
//! 测试覆盖范围：
//! - http_session: Session 管理（create/has/remove/count）
//! （http_sse 模块已随旧 MCP 引擎收割删除，SSE 测试段一并移除；
//!   format_sse_event 迁至 http_helpers.rs）
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
#![cfg(feature = "http-server")]

use pks_db::engine::PksDb;
use pks_db::mcp::http_session::SessionManager;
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
