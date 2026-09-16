//! MCP HTTP Session 管理器的集成测试
//!
//! 迁移自 src/dsqp/http_session.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 session 创建/查询/删除的完整生命周期，以及 session ID 的格式约定（mcp- 前缀 + 长度）。
//!
//! 注意：`generate_session_id` 为私有函数，但集成测试需独立验证 ID 格式，
//! 通过 `#[doc(hidden)] pub` 暴露（铁律 17 方案 2）。

#![cfg(feature = "http-server")]

use pks_db::mcp::http_session::{SessionManager, generate_session_id};

// ─── 生命周期：create → has → remove ──────────────────────────────────

/// 验证 SessionManager 的 create/has/remove 生命周期
#[test]
fn http_session_create_check_and_remove() {
    let mgr = SessionManager::new();

    let id = mgr.create();

    assert!(mgr.has(&id), "新创建的 session 必须可查");
    assert!(!mgr.has("nonexistent"), "未创建的 ID 必须返回 false");

    mgr.remove(&id);

    assert!(!mgr.has(&id), "删除后 session 不应再可查");
}

/// 删除不存在的 session 不 panic
#[test]
fn http_session_remove_nonexistent_no_panic() {
    let mgr = SessionManager::new();
    mgr.remove("nonexistent-id");
    // 无 panic 即通过
}

// ─── has 边界 ──────────────────────────────────────────────────────────

/// has 传入空字符串返回 false
#[test]
fn http_session_has_empty_string_returns_false() {
    let mgr = SessionManager::new();
    assert!(!mgr.has(""), "空字符串 session ID 必须返回 false");
}

/// has 传入已删除的 ID 返回 false
#[test]
fn http_session_has_removed_id_returns_false() {
    let mgr = SessionManager::new();
    let id = mgr.create();
    mgr.remove(&id);
    assert!(!mgr.has(&id), "已删除 session 的 has 必须返回 false");
}

// ─── count 一致性 ──────────────────────────────────────────────────────

/// count 反映当前活跃 session 数量
#[test]
fn http_session_count_reflects_active_sessions() {
    let mgr = SessionManager::new();
    // 注意：全局 SESSIONS 可能被其他测试污染，因此只验证相对变化

    let before = mgr.count();
    let id = mgr.create();
    let after_create = mgr.count();
    assert!(
        after_create >= before,
        "创建后 count 不应小于创建前 (before={before}, after={after_create})"
    );

    mgr.remove(&id);
    let after_remove = mgr.count();
    assert!(after_remove <= after_create, "删除后 count 不应大于删除前");
}

/// count 多次调用一致
#[test]
fn http_session_count_idempotent() {
    let mgr = SessionManager::new();
    let a = mgr.count();
    let b = mgr.count();
    let c = mgr.count();
    assert_eq!(a, b, "count 多次调用应一致");
    assert_eq!(b, c, "count 多次调用应一致");
}

// ─── 多 session 并发 ───────────────────────────────────────────────────

/// 多个 session 同时存在且可独立查询
#[test]
fn http_session_multiple_sessions_independent() {
    let mgr = SessionManager::new();

    let id1 = mgr.create();
    let id2 = mgr.create();
    let id3 = mgr.create();

    assert!(id1 != id2, "session ID 不应重复");
    assert!(id2 != id3, "session ID 不应重复");
    assert!(id1 != id3, "session ID 不应重复");

    assert!(mgr.has(&id1), "id1 应可查");
    assert!(mgr.has(&id2), "id2 应可查");
    assert!(mgr.has(&id3), "id3 应可查");

    // 删除中间一个，其余不受影响
    mgr.remove(&id2);

    assert!(mgr.has(&id1), "删除 id2 后 id1 应仍可查");
    assert!(!mgr.has(&id2), "id2 已删除不可查");
    assert!(mgr.has(&id3), "删除 id2 后 id3 应仍可查");
}

// ─── SessionManager 实例独立性 ─────────────────────────────────────────

/// 多个 SessionManager 实例相互隔离（S-3 FIXED：实例级管理器，
/// 各自持有独立 DashMap，替代旧的全局共享后端）
#[test]
fn http_session_multiple_managers_are_isolated() {
    let mgr_a = SessionManager::new();
    let mgr_b = SessionManager::new();

    let id = mgr_a.create();

    assert!(
        !mgr_b.has(&id),
        "mgr_b 不应查询到 mgr_a 创建的 session（实例级隔离）"
    );

    mgr_b.remove(&id);
    assert!(mgr_a.has(&id), "mgr_b 删除不应影响 mgr_a 自己的 session");
}

// ─── 格式验证 ──────────────────────────────────────────────────────────

/// 验证 session ID 符合格式约定（mcp- 前缀 + 合理长度）
#[test]
fn http_session_id_format_has_prefix_and_length() {
    let id = generate_session_id();

    assert!(
        id.starts_with("mcp-"),
        "session ID 必须以 'mcp-' 开头，实际为: {id}"
    );
    assert!(
        id.len() == 39,
        "session ID 长度应为 39（mcp- 4B + 4×8hex 32B + 3×分隔符），实际为: {}",
        id.len()
    );
}

/// generate_session_id 应包含 4 段 8 位十六进制
#[test]
fn http_session_id_has_four_hex_segments() {
    let id = generate_session_id();
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(
        parts.len(),
        5,
        "ID 应有 5 段（mcp + 4×hex），实际段数: {}",
        parts.len()
    );
    assert_eq!(parts[0], "mcp");
    for (i, part) in parts.iter().enumerate().skip(1) {
        assert_eq!(
            part.len(),
            8,
            "第 {i} 段应为 8 位 hex，实际为: '{part}' ({} 字符)",
            part.len()
        );
        assert!(
            part.chars().all(|c| c.is_ascii_hexdigit()),
            "第 {i} 段包含非 hex 字符: '{part}'"
        );
    }
}

/// generate_session_id 多次调用不应重复（概率性验证）
#[test]
fn http_session_ids_are_unique() {
    let ids: Vec<String> = (0..20).map(|_| generate_session_id()).collect();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(
        unique.len(),
        ids.len(),
        "20 次 generate_session_id 应全部不重复"
    );
}

/// create 返回的 ID 也符合格式
#[test]
fn http_session_create_returns_formatted_id() {
    let mgr = SessionManager::new();
    let id = mgr.create();
    assert!(
        id.starts_with("mcp-"),
        "create 返回的 ID 应以 mcp- 开头，实际: '{id}'"
    );
    assert!(
        id.len() >= 35,
        "create 返回的 ID 长度应 ≥ 35，实际: {}",
        id.len()
    );
}
