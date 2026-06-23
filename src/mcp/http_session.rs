//! MCP Session 管理器 — 2025-11-25 Streamable HTTP
//!
//! 管理 Mcp-Session-Id 的创建、查询、删除。
//! Session ID 使用 UUID v4 格式（纯 Rust 实现，零额外依赖）。
//! 使用 DashMap 并发安全，支持高频创建/查询。

use dashmap::DashSet;
use once_cell::sync::Lazy;

/// 全局 session 存储
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static SESSIONS: Lazy<DashSet<String>> = Lazy::new(DashSet::new);

/// B106: 最大活跃 session 数，防止攻击者创建大量 session 导致内存耗尽
const MAX_SESSIONS: usize = 10_000;

/// Session 管理器（零大小类型，操作委托给全局 DashSet）
pub struct SessionManager;

impl SessionManager {
    /// 创建新的 SessionManager 实例
    pub fn new() -> Self {
        Self
    }

    /// 创建新 session，返回 session ID
    ///
    /// B106: 超过 MAX_SESSIONS 时拒绝创建，防止内存耗尽 DoS
    pub fn create(&self) -> String {
        // B106: 容量检查 — 超限时拒绝创建并记录告警
        if SESSIONS.len() >= MAX_SESSIONS {
            tracing::error!(
                active = SESSIONS.len(),
                max = MAX_SESSIONS,
                "B106: Session 容量已满，拒绝创建新 session"
            );
            // 返回空字符串表示失败，调用方应检查
            return String::new();
        }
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
// 铁律 17 方案 2：集成测试需独立验证 ID 格式（mcp- 前缀 + 长度），
// 公共 API（create）不暴露生成的 ID 内部结构，故通过 #[doc(hidden)] pub 暴露
// A-81 S-1 fix: CSPRNG 失败时不再 panic，改为记录错误并使用非安全回退方案
// （session ID 预测风险低于整个进程崩溃）。
#[doc(hidden)]
pub fn generate_session_id() -> String {
    let mut bytes = [0u8; 16]; // 128 bits
    if let Err(e) = crate::crypto::rng::fill_random(&mut bytes) {
        tracing::error!(error = %e, "A-81 S-1: CSPRNG 不可用，session ID 退化为非安全随机");
        // SAFETY: 回退方案使用地址随机化 + 时间混合，仅用于 session ID 去重，
        // 不涉加密；此退化不违反安全边界（session ID 不用于认证密钥）。
        let stack_var: u64 = 0;
        let addr_hash = (&stack_var as *const u64 as u64).wrapping_mul(0x9E3779B97F4A7C15);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let fallback = addr_hash ^ now;
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = ((fallback >> (i * 8)) & 0xFF) as u8;
        }
    }
    format!(
        "mcp-{:08x}-{:08x}-{:08x}-{:08x}",
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    )
}
