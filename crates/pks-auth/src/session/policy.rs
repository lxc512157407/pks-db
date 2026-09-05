//! 会话新鲜度策略（三级失效模型）——OpSensitivity/SessionPolicy/FreshnessResult + 策略读写 impl。

use std::collections::HashMap;
use parking_lot::RwLock;
use std::time::SystemTime;

use super::{Session, SessionStore};

// ──────────────────────────────────────────────────────────────────────────────
// 会话新鲜度策略（三级失效模型）
// ──────────────────────────────────────────────────────────────────────────────

/// 操作敏感度分级（决定需要多近的 SM9 完整验签）。
///
/// 模型：读操作宽松，DML 适中，DDL（结构性破坏）严格。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpSensitivity {
    /// 读（SELECT/查询）：会话有效即可，无需新鲜验签
    Read,
    /// 写（INSERT/UPDATE/DELETE）：需中等新鲜的验签
    Write,
    /// 结构变更（CREATE/DROP/ALTER/TRUNCATE）：需很新鲜的验签（默认 10min）
    Schema,
}

/// 会话新鲜度策略：各敏感度级别的窗口（秒）。
///
/// 默认（用户选定的"宽松"档）：
/// - Read：无上限（会话有效即放行）
/// - Write：30min
/// - Schema：10min
///
/// 可通过 `with_policy` 收紧/放宽。所有窗口均受会话绝对 TTL（默认 8h）约束。
#[derive(Debug, Clone, Copy)]
pub struct SessionPolicy {
    /// Read 的新鲜窗口（秒）；None = 无上限（仅受 TTL 约束）
    pub read_window_secs: Option<u64>,
    /// Write 的新鲜窗口（秒）
    pub write_window_secs: u64,
    /// Schema/DDL 的新鲜窗口（秒）
    pub schema_window_secs: u64,
}

impl Default for SessionPolicy {
    fn default() -> Self {
        Self {
            read_window_secs: None, // 读宽松：会话有效即可
            write_window_secs: 30 * 60,
            schema_window_secs: 10 * 60,
        }
    }
}

impl SessionPolicy {
    /// 取给定敏感度的新鲜窗口（None 表示无上限）。
    pub fn window_for(&self, s: OpSensitivity) -> Option<u64> {
        match s {
            OpSensitivity::Read => self.read_window_secs,
            OpSensitivity::Write => Some(self.write_window_secs),
            OpSensitivity::Schema => Some(self.schema_window_secs),
        }
    }
}

/// 新鲜度检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreshnessResult {
    /// 放行：会话有效且敏感度窗口内。
    Fresh,
    /// 过期：会话不存在或已过 TTL —— 客户端需重新认证（重新走 SM9 握手）。
    Expired,
    /// 陈旧：会话有效但距上次完整验签超过窗口 —— 客户端需重签刷新 last_auth。
    Stale {
        /// 距上次完整验签的秒数
        since_auth: u64,
        /// 该敏感度要求的新鲜窗口（秒）
        window: u64,
    },
}

impl SessionStore {
    /// 带自定义新鲜度策略构造（高安全场景收紧窗口）。
    pub fn with_policy(
        ttl_secs: u64,
        max_sessions_per_principal: usize,
        policy: SessionPolicy,
    ) -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl_secs,
            max_sessions_per_principal,
            policy,
        }
    }
}
