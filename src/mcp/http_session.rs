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

/// 生成安全的 session ID（使用密码学安全随机数）
///
/// H81 修复：使用项目内置 CSPRng 生成 128 位随机值，替换可预测的时间戳+计数器方案。
fn generate_session_id() -> String {
    let mut bytes = [0u8; 16]; // 128 bits
    crate::crypto::rng::fill_random(&mut bytes).expect("CSPRNG 不可用");
    format!(
        "mcp-{:08x}-{:08x}-{:08x}-{:08x}",
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    )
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
