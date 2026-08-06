//! L0 会话层 —— 网络路径（HTTP/gRPC）的认证结果缓存
//!
//! # 为什么需要它
//!
//! SM9 验签含一次 R-ate 配对运算（单次 ~ms 级）。若每个 DSQP 请求都重验签，
//! 对数据库是**性能灾难**。数据库连接是长会话：首次请求做完整 SM9 验签拿到
//! `Principal`，之后用 `session_id` 复用，避开热路径上的配对运算。
//!
//! # 分层（关键设计约束）
//!
//! ```text
//!  HTTP 请求(带 SM9 签名) ──► Sm9Authenticator::verify_request ──► Principal
//!                                  (纯密码学验证，不创建会话)
//!                                                                      │
//!                                  SessionStore::issue(principal, ttl) ◄┘
//!                                          (会话层，独立的缓存关注点)
//!                                                                      │
//!                                  返回 session_id 给客户端              ▼
//!  后续请求(带 session_id) ──► SessionStore::get(id) ──► Principal (缓存命中，零配对)
//! ```
//!
//! **分层铁律**：`Sm9Authenticator` 只做密码学验证、返回 `Principal`，**不创建会话**。
//! 会话创建是它之上的独立关注点。这样：
//! - 认证器可独立测试、可被嵌入式路径复用（嵌入式无会话）
//! - 会话策略（TTL/绑定/配额）可独立演进，不污染密码学代码
//! - 性能目标（避开热路径配对）反而达成得更干净
//!
//! # 适用范围
//!
//! 仅**网络路径**（HTTP/gRPC）使用会话。**嵌入式库 API 无会话**——宿主直接
//! 构造 `Principal`（如 `Principal::super_admin`）传给 `authorize`，进程内调用。

use std::collections::HashMap;
use std::time::SystemTime;

use std::sync::atomic::{AtomicU64, Ordering};
use parking_lot::RwLock;

use super::{Principal, sm9_auth::now_secs};

/// 默认会话 TTL（8 小时，数据库长连接典型值）
pub const DEFAULT_SESSION_TTL_SECS: u64 = 8 * 3600;
/// 默认每用户最大并发会话数（防资源耗尽，P2 配额的初始值）
pub const DEFAULT_MAX_SESSIONS_PER_PRINCIPAL: usize = 16;

/// 进程级单调递增会话序号 —— 配额淘汰的确定性排序键。
///
/// 不用 `created_at`（毫秒级时间戳在高速创建时分辨率不足，导致淘汰不确定）。
static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_seq() -> u64 {
    SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// 会话 —— 一条已认证连接的复用凭据
///
/// v1 最小集：id + Principal + 时间戳 + 单调序号。IP/UA 绑定、角色切换（`SET ROLE`）
/// 为 P2/P1 增量，不进 v1 以避免过度设计。
#[derive(Debug, Clone)]
pub struct Session {
    /// 会话 ID（客户端凭此复用，等价 session token）
    pub id: String,
    /// 已验证主体（来自 Sm9Authenticator）
    pub principal: Principal,
    /// 单调序号（配额淘汰的确定性排序键）
    pub seq: u64,
    /// 创建时间（Unix 秒）
    pub created_at: u64,
    /// 最后活跃时间（Unix 秒）—— 懒过期与 idle 超时用
    pub last_active: u64,
    /// 过期时间（Unix 秒）
    pub expires_at: u64,
}

impl Session {
    /// 是否已过期
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

/// 会话存储 —— session_id → Session 的带 TTL 缓存
///
/// v1 实现：`parking_lot::RwLock<HashMap>` + 读时懒过期 + 每用户配额。
/// 生产可平滑替换为 `moka`（已有依赖）拿 LRU + 主动 TTL 淘汰，接口不变。
pub struct SessionStore {
    inner: RwLock<HashMap<String, Session>>,
    ttl_secs: u64,
    max_sessions_per_principal: usize,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl_secs: DEFAULT_SESSION_TTL_SECS,
            max_sessions_per_principal: DEFAULT_MAX_SESSIONS_PER_PRINCIPAL,
        }
    }
}

impl SessionStore {
    /// 自定义 TTL / 配额构造（高安全场景可收紧）
    pub fn new(ttl_secs: u64, max_sessions_per_principal: usize) -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl_secs,
            max_sessions_per_principal,
        }
    }

    /// 颁发新会话。调用方需**先**通过 `Sm9Authenticator::verify_request` 拿到
    /// 已验证 `Principal`，再传给本方法。
    ///
    /// 返回的 `Session` 的 `id` 即客户端后续请求携带的会话凭据。
    pub fn issue(&self, principal: Principal) -> Session {
        let now = now_secs();
        let session = Session {
            id: generate_session_id(),
            principal,
            seq: next_seq(),
            created_at: now,
            last_active: now,
            expires_at: now.saturating_add(self.ttl_secs),
        };

        let mut inner = self.inner.write();
        // 配额：淘汰该 principal 最早的会话（FIFO）
        self.evict_to_quota(&mut inner, &session.principal.id);
        inner.insert(session.id.clone(), session.clone());
        session
    }

    /// 颁发新会话，使用调用方指定的 session_id（集成 MCP/HTTP session 时使用）。
    ///
    /// 例如：MCP `mcp-session-id` 可直接作为 auth session_id，无需两层 session 映射。
    pub fn issue_with_id(&self, principal: Principal, session_id: String) -> Session {
        let now = now_secs();
        let session = Session {
            id: session_id,
            principal,
            seq: next_seq(),
            created_at: now,
            last_active: now,
            expires_at: now.saturating_add(self.ttl_secs),
        };

        let mut inner = self.inner.write();
        self.evict_to_quota(&mut inner, &session.principal.id);
        inner.insert(session.id.clone(), session.clone());
        session
    }

    /// 按 session_id 取已验证 Principal（命中且未过期）。命中即刷新活跃时间。
    pub fn get(&self, session_id: &str) -> Option<Principal> {
        let now = now_secs();
        let mut inner = self.inner.write();
        let session = inner.get_mut(session_id)?;
        if session.is_expired(now) {
            inner.remove(session_id);
            return None;
        }
        session.last_active = now;
        Some(session.principal.clone())
    }

    /// 取整个会话（HTTP 层可能需要 created_at 等元信息）
    pub fn get_session(&self, session_id: &str) -> Option<Session> {
        let now = now_secs();
        let mut inner = self.inner.write();
        let session = inner.get_mut(session_id)?;
        if session.is_expired(now) {
            inner.remove(session_id);
            return None;
        }
        session.last_active = now;
        Some(session.clone())
    }

    /// 吊销会话（登出 / REVOKE 即时生效）
    pub fn invalidate(&self, session_id: &str) -> bool {
        self.inner.write().remove(session_id).is_some()
    }

    /// 吊销某 principal 的全部会话（用户禁用 / 密钥轮换时）
    pub fn invalidate_all_for(&self, principal_id: &str) -> usize {
        let mut inner = self.inner.write();
        let drain_ids: Vec<String> = inner
            .iter()
            .filter(|(_, s)| s.principal.id == principal_id)
            .map(|(k, _)| k.clone())
            .collect();
        for id in &drain_ids {
            inner.remove(id);
        }
        drain_ids.len()
    }

    /// 当前活跃会话数（监控 / 配额检查）
    pub fn active_count(&self) -> usize {
        let now = now_secs();
        self.inner
            .read()
            .values()
            .filter(|s| !s.is_expired(now))
            .count()
    }

    /// 主动清扫过期会话（可选；读路径已懒过期，此为内存回收）
    pub fn sweep_expired(&self) -> usize {
        let now = now_secs();
        let mut inner = self.inner.write();
        let expired: Vec<String> = inner
            .iter()
            .filter(|(_, s)| s.is_expired(now))
            .map(|(k, _)| k.clone())
            .collect();
        for id in &expired {
            inner.remove(id);
        }
        expired.len()
    }

    /// 配额淘汰：同一 principal 超过上限时移除序号最早（即最先创建）的会话
    fn evict_to_quota(&self, inner: &mut HashMap<String, Session>, principal_id: &str) {
        let mut owned: Vec<(String, u64)> = inner
            .iter()
            .filter(|(_, s)| s.principal.id == principal_id)
            .map(|(k, s)| (k.clone(), s.seq))
            .collect();
        while owned.len() >= self.max_sessions_per_principal {
            // 移除 seq 最小的（确定性：单调序号不依赖时间分辨率）
            if let Some(pos) = owned
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, seq))| *seq)
                .map(|(i, _)| i)
            {
                let (id, _) = owned.remove(pos);
                inner.remove(&id);
            } else {
                break;
            }
        }
    }
}

/// 生成会话 ID：`pks_sess_<时间戳>_<16 hex 随机>`
///
/// 用项目内 CSPRNG（`crypto::rng`），非可猜测。128 bit 熵足够防爆破。
fn generate_session_id() -> String {
    let mut rand_bytes = [0u8; 16];
    let _ = crate::crypto::rng::fill_random(&mut rand_bytes);
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("pks_sess_{ts}_{}", hex_encode(&rand_bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::PrincipalKind;

    fn p(name: &str) -> Principal {
        Principal {
            id: name.into(),
            kind: PrincipalKind::Agent,
            tenant_id: None,
            roles: vec!["agent_scoped".into()],
            enabled: true,
        }
    }

    #[test]
    fn issue_and_get_roundtrip() {
        let store = SessionStore::default();
        let session = store.issue(p("agent-1"));
        // 命中
        let got = store.get(&session.id).expect("应命中");
        assert_eq!(got.id, "agent-1");
        assert!(got.has_role("agent_scoped"));
    }

    #[test]
    fn invalidate_clears_session() {
        let store = SessionStore::default();
        let session = store.issue(p("agent-1"));
        assert!(store.invalidate(&session.id));
        assert!(store.get(&session.id).is_none());
    }

    #[test]
    fn invalidate_all_for_principal() {
        let store = SessionStore::default();
        store.issue(p("agent-1"));
        store.issue(p("agent-1"));
        store.issue(p("agent-2"));
        assert_eq!(store.active_count(), 3);
        assert_eq!(store.invalidate_all_for("agent-1"), 2);
        assert_eq!(store.active_count(), 1);
    }

    #[test]
    fn quota_evicts_oldest() {
        let store = SessionStore::new(DEFAULT_SESSION_TTL_SECS, 2);
        // 单调序号保证创建顺序确定，无需 sleep 等待时间分辨率
        let s1 = store.issue(p("agent-1"));
        let s2 = store.issue(p("agent-1"));
        let s3 = store.issue(p("agent-1")); // 触发淘汰 s1（seq 最小）
        assert!(store.get(&s1.id).is_none(), "最早的 s1 应被淘汰");
        assert!(store.get(&s2.id).is_some());
        assert!(store.get(&s3.id).is_some());
    }

    #[test]
    fn unknown_session_returns_none() {
        let store = SessionStore::default();
        assert!(store.get("pks_sess_bogus").is_none());
    }

    #[test]
    fn session_id_format_and_entropy() {
        let id = generate_session_id();
        assert!(id.starts_with("pks_sess_"), "前缀应为 pks_sess_");
        // 时间戳 + 32 hex 字符随机
        assert!(id.len() > "pks_sess_".len() + 32);
    }
}
