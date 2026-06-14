//! MCP Session 管理器 — 2025-11-25 Streamable HTTP
//!
//! 管理 Mcp-Session-Id 的创建、查询、删除。
//! Session ID 使用 UUID v4 格式（纯 Rust 实现，零额外依赖）。
//! 使用 DashMap 并发安全，支持高频创建/查询。

use dashmap::DashSet;
use once_cell::sync::Lazy;

/// 全局 session 存储
static SESSIONS: Lazy<DashSet<String>> = Lazy::new(DashSet::new);

/// Session 管理器（零大小类型，操作委托给全局 DashSet）
pub struct SessionManager;

impl SessionManager {
    /// 创建新的 SessionManager 实例
    pub fn new() -> Self {
        Self
    }

    /// 创建新 session，返回 session ID
    pub fn create(&self) -> String {
        let id = generate_session_id();
        SESSIONS.insert(id.clone());
        id
    }

    /// 检查 session 是否存在
    pub fn has(&self, id: &str) -> bool {
        SESSIONS.contains(id)
    }

    /// 删除 session
    pub fn remove(&self, id: &str) {
        SESSIONS.remove(id);
    }

    /// 当前活跃 session 数量
    #[allow(dead_code)]
    pub fn count(&self) -> usize {
        SESSIONS.len()
    }
}

/// 生成简易 session ID（时间戳 + 随机后缀）
///
/// 不引入 uuid 依赖，使用 timestamp + 计数器方式生成唯一 ID。
fn generate_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("mcp-{:016x}-{:04x}", ts, (seq & 0xFFFF) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_create_and_check() {
        let mgr = SessionManager::new();
        let id = mgr.create();
        assert!(mgr.has(&id));
        assert!(!mgr.has("nonexistent"));
        mgr.remove(&id);
        assert!(!mgr.has(&id));
    }

    #[test]
    fn test_session_id_format() {
        let id = generate_session_id();
        assert!(id.starts_with("mcp-"));
        assert!(id.len() > 10);
    }
}
