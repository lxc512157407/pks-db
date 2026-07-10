//! MCP Session 管理器 — 2025-11-25 Streamable HTTP
//!
//! 管理 Mcp-Session-Id 的创建、查询、删除。
//! Session ID 使用 UUID v4 格式（纯 Rust 实现，零额外依赖）。
//! 使用 DashMap 并发安全，支持高频创建/查询。

use dashmap::DashMap;
use std::sync::Arc;

/// B106: 最大活跃 session 数，防止攻击者创建大量 session 导致内存耗尽
const MAX_SESSIONS: usize = 10_000;

/// L35: session TTL，避免长期运行时 session 无限增长
const SESSION_TTL_SECS: u64 = 60 * 60;

#[derive(Clone, Copy)]
struct SessionRecord {
    created_at: u64,
    last_seen: u64,
}

/// S-3 FIXED: 实例级 Session 管理器 — 支持多实例隔离
pub struct SessionManager {
    sessions: Arc<DashMap<String, SessionRecord>>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self {
            sessions: Arc::new(DashMap::new()),
        }
    }
}

impl SessionManager {
    /// 创建新的 SessionManager 实例
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建新 session，返回 session ID
    ///
    /// B106: 超过 MAX_SESSIONS 时拒绝创建，防止内存耗尽 DoS
    pub fn create(&self) -> String {
        self.cleanup_expired();
        // B106: 容量检查 — 超限时拒绝创建并记录告警
        if self.sessions.len() >= MAX_SESSIONS {
            tracing::error!(
                active = self.sessions.len(),
                max = MAX_SESSIONS,
                "B106: Session 容量已满，拒绝创建新 session"
            );
            // 返回空字符串表示失败，调用方应检查
            return String::new();
        }
        let id = match try_generate_session_id() {
            Some(id) => id,
            None => return String::new(),
        };
        let now = now_secs();
        self.sessions.insert(
            id.clone(),
            SessionRecord {
                created_at: now,
                last_seen: now,
            },
        );
        id
    }

    /// 检查 session 是否存在，并刷新 last_seen
    pub fn has(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        self.cleanup_expired();
        if let Some(mut record) = self.sessions.get_mut(id) {
            let now = now_secs();
            if is_expired(*record, now) {
                drop(record);
                self.sessions.remove(id);
                return false;
            }
            record.last_seen = now;
            true
        } else {
            false
        }
    }

    /// 删除 session
    pub fn remove(&self, id: &str) {
        self.sessions.remove(id);
    }

    /// 当前活跃 session 数量
    #[allow(dead_code)]
    pub fn count(&self) -> usize {
        self.cleanup_expired();
        self.sessions.len()
    }

    fn cleanup_expired(&self) {
        let now = now_secs();
        self.sessions.retain(|_, record| !is_expired(*record, now));
    }
}

fn is_expired(record: SessionRecord, now: u64) -> bool {
    now.saturating_sub(record.last_seen) > SESSION_TTL_SECS
        || now.saturating_sub(record.created_at) > SESSION_TTL_SECS * 24
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 生成安全的 session ID（使用密码学安全随机数）
///
/// H81 修复：使用项目内置 CSPRNG 生成 128 位随机值，替换可预测的时间戳+计数器方案。
// 铁律 17 方案 2：集成测试需独立验证 ID 格式（mcp- 前缀 + 长度），
// 公共 API（create）不暴露生成的 ID 内部结构，故通过 #[doc(hidden)] pub 暴露
#[doc(hidden)]
pub fn generate_session_id() -> String {
    try_generate_session_id().unwrap_or_default()
}

fn try_generate_session_id() -> Option<String> {
    let mut bytes = [0u8; 16]; // 128 bits
    if let Err(e) = crate::crypto::rng::fill_random(&mut bytes) {
        tracing::error!(error = %e, "L36: CSPRNG 不可用，拒绝创建 session ID");
        if allow_insecure_fallback() {
            tracing::warn!("PKS_MCP_ALLOW_INSECURE 已启用，session ID 使用非安全回退方案");
            fill_insecure_fallback(&mut bytes);
        } else {
            return None;
        }
    }
    Some(format!(
        "mcp-{:08x}-{:08x}-{:08x}-{:08x}",
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    ))
}

fn allow_insecure_fallback() -> bool {
    std::env::var("PKS_MCP_ALLOW_INSECURE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn fill_insecure_fallback(bytes: &mut [u8; 16]) {
    let stack_var: u64 = 0;
    let addr_hash = (&stack_var as *const u64 as u64).wrapping_mul(0x9E3779B97F4A7C15);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let fallback = addr_hash ^ now;
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = ((fallback >> ((i % 8) * 8)) & 0xFF) as u8;
    }
}

// ============ 全局单例（向后兼容） ============
// S-3 NOTE: 保留全局实例以支持现有API，新代码应通过SessionManager实例调用

static GLOBAL_SESSION_MANAGER: once_cell::sync::Lazy<SessionManager> =
    once_cell::sync::Lazy::new(SessionManager::new);

/// 全局 Session 管理器访问器（向后兼容）
pub fn global_session_manager() -> &'static SessionManager {
    &GLOBAL_SESSION_MANAGER
}
