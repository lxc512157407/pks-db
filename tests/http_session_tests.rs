//! MCP HTTP Session 管理器的集成测试
//!
//! 迁移自 src/mcp/http_session.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 session 创建/查询/删除的完整生命周期，以及 session ID 的格式约定（mcp- 前缀 + 长度）。
//!
//! 注意：`generate_session_id` 为私有函数，但集成测试需独立验证 ID 格式，
//! 通过 `#[doc(hidden)] pub` 暴露（铁律 17 方案 2）。

#![cfg(feature = "http-server")]

use pks_db::mcp::http_session::{SessionManager, generate_session_id};

/// 验证 SessionManager 的 create/has/remove 生命周期
#[test]
fn http_session_create_check_and_remove() {
    // Arrange
    let mgr = SessionManager::new();

    // Act — 创建 session
    let id = mgr.create();

    // Assert — 创建后可查询到，且不存在的 ID 查询为 false
    assert!(mgr.has(&id), "新创建的 session 必须可查");
    assert!(!mgr.has("nonexistent"), "未创建的 ID 必须返回 false");

    // Act — 删除 session
    mgr.remove(&id);

    // Assert — 删除后不可查
    assert!(!mgr.has(&id), "删除后 session 不应再可查");
}

/// 验证 session ID 符合格式约定（mcp- 前缀 + 合理长度）
#[test]
fn http_session_id_format_has_prefix_and_length() {
    // Act
    let id = generate_session_id();

    // Assert — 必须以 "mcp-" 开头，且整体长度 > 10（4 段 8 位 hex + 分隔符）
    assert!(
        id.starts_with("mcp-"),
        "session ID 必须以 'mcp-' 开头，实际为: {}",
        id
    );
    assert!(
        id.len() > 10,
        "session ID 长度应 > 10，实际为: {}",
        id.len()
    );
}
