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

use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::Principal;
#[cfg(feature = "crypto-gm")]
use super::sm9_auth::now_secs;

/// crypto-gm 关闭时的 now_secs 替身：与 sm9_auth::now_secs 行为一致（系统 Unix 秒）。
/// 会话层的时间用途不依赖国密，故提供纯系统时钟回退。
#[cfg(not(feature = "crypto-gm"))]
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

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
    /// 最近一次完整 SM9 验签时间（Unix 秒）—— 新鲜度门用。
    ///
    /// issue 时初始化为创建时间；敏感操作要求 last_auth 在窗口内（如 DDL 10min）。
    pub last_auth: u64,
}

impl Session {
    /// 是否已过期
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

/// plan26 3.7：会话管理视图（脱敏——不含 session_id，踢出句柄用 seq）。
#[derive(Debug, Clone)]
pub struct SessionView {
    /// 踢出句柄（进程内单调序号，唯一且零 token 泄漏）
    pub seq: u64,
    /// 主体标识
    pub principal_id: String,
    /// 创建时间（Unix 秒）
    pub created_at: u64,
    /// 最后活跃时间（Unix 秒）
    pub last_active: u64,
    /// 过期时间（Unix 秒）
    pub expires_at: u64,
    /// 最近完整验签时间（Unix 秒）
    pub last_auth: u64,
}

/// 会话存储 —— session_id → Session 的带 TTL 缓存
///
/// v1 实现：`parking_lot::RwLock<HashMap>` + 读时懒过期 + 每用户配额。
/// 生产可平滑替换为 `moka`（已有依赖）拿 LRU + 主动 TTL 淘汰，接口不变。
pub struct SessionStore {
    inner: RwLock<HashMap<String, Session>>,
    ttl_secs: u64,
    max_sessions_per_principal: usize,
    policy: SessionPolicy,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl_secs: DEFAULT_SESSION_TTL_SECS,
            max_sessions_per_principal: DEFAULT_MAX_SESSIONS_PER_PRINCIPAL,
            policy: SessionPolicy::default(),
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
            policy: SessionPolicy::default(),
        }
    }

    /// 当前新鲜度策略（供 HTTP 边界构造 task-local `AuthSnapshot` 快照用）。
    ///
    /// freshness 钩子在 leader_dml 前置层零查询判断窗口，需要这份策略；
    /// 不持有 `SessionStore`，避免跨层注入。
    pub fn policy(&self) -> SessionPolicy {
        self.policy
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
            last_auth: now,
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
            last_auth: now,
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

    /// plan26 3.7：活跃会话清单（管理视图数据源）。
    ///
    /// 返回脱敏视图：不含 session_id（完整 token 是客户端凭据，绝不出现在
    /// 管理 API 响应里）。踢出句柄用 `seq`——进程内单调序号，唯一且零
    /// token 泄漏。按创建时间倒序（最新在前）。
    ///
    /// 注：不能用 id 前缀做句柄——所有 id 共享字面前缀 `pks_sess_{ts}`，
    /// 短前缀恒歧义、长前缀泄漏 token 熵（seq 方案一举两得）。
    pub fn list_sessions(&self) -> Vec<SessionView> {
        let now = now_secs();
        let mut views: Vec<SessionView> = self
            .inner
            .read()
            .values()
            .filter(|s| !s.is_expired(now))
            .map(|s| SessionView {
                seq: s.seq,
                principal_id: s.principal.id.clone(),
                created_at: s.created_at,
                last_active: s.last_active,
                expires_at: s.expires_at,
                last_auth: s.last_auth,
            })
            .collect();
        views.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.seq.cmp(&b.seq)));
        views
    }

    /// plan26 3.7：按序号吊销会话（管理踢出）。
    ///
    /// seq 是 [`Self::list_sessions`] 回传的踢出句柄（进程内唯一单调序号）。
    /// 返回 true = 已吊销；false = 无活跃会话持有该 seq。
    pub fn invalidate_by_seq(&self, seq: u64) -> bool {
        let now = now_secs();
        let mut inner = self.inner.write();
        let target = inner
            .iter()
            .find(|(_, s)| s.seq == seq && !s.is_expired(now))
            .map(|(k, _)| k.clone());
        match target {
            Some(k) => {
                inner.remove(&k);
                true
            }
            None => false,
        }
    }

    /// plan26 3.7：构建期策略快照（TTL/配额/freshness 窗口，管理视图用）。
    pub fn policy_snapshot(&self) -> (u64, usize, SessionPolicy) {
        (self.ttl_secs, self.max_sessions_per_principal, self.policy)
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

    // ── 新鲜度门（敏感操作要求最近的完整 SM9 验签） ────────────────────────

    /// 刷新 last_auth（再次通过完整 SM9 验签后调用，重开敏感操作窗口）。
    pub fn refresh_auth(&self, session_id: &str) -> bool {
        let now = now_secs();
        let mut inner = self.inner.write();
        if let Some(s) = inner.get_mut(session_id) {
            s.last_auth = now;
            true
        } else {
            false
        }
    }

    /// 新鲜度检查：给定会话 + 操作敏感度，判断是否需要重新做 SM9 握手。
    ///
    /// - 过期/不存在会话 → `Expired`（客户端需重新认证）
    /// - 敏感操作且距 last_auth 超过其窗口 → `Stale`（客户端需重签刷新 last_auth）
    /// - 否则 → `Fresh`（放行）
    pub fn check_freshness(&self, session_id: &str, sensitivity: OpSensitivity) -> FreshnessResult {
        let now = now_secs();
        let mut inner = self.inner.write();
        let session = match inner.get_mut(session_id) {
            Some(s) => s,
            None => return FreshnessResult::Expired,
        };
        if session.is_expired(now) {
            inner.remove(session_id);
            return FreshnessResult::Expired;
        }
        // 距最近完整验签的秒数
        let since_auth = now.saturating_sub(session.last_auth);
        match self.policy.window_for(sensitivity) {
            None => {} // Read 无上限：会话有效即放行
            Some(window) if since_auth > window => {
                return FreshnessResult::Stale { since_auth, window };
            }
            Some(_) => {}
        }
        // 放行：顺便刷新活跃时间
        session.last_active = now;
        FreshnessResult::Fresh
    }

    /// 距上次完整验签的秒数（监控/调试用）。
    pub fn last_auth_secs(&self, session_id: &str) -> Option<u64> {
        let now = now_secs();
        self.inner
            .read()
            .get(session_id)
            .map(|s| now.saturating_sub(s.last_auth))
    }

    /// 会话在给定时刻是否有效（未过期）。测试辅助，不刷新活跃时间。
    pub fn is_valid_at(&self, session_id: &str, now: u64) -> bool {
        self.inner
            .read()
            .get(session_id)
            .map(|s| !s.is_expired(now))
            .unwrap_or(false)
    }
}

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
///
/// 用项目内 CSPRNG（`crypto::rng`），非可猜测。128 bit 熵足够防爆破。
fn generate_session_id() -> String {
    let mut rand_bytes = [0u8; 16];
    let _ = pks_crypto::crypto::rng::fill_random(&mut rand_bytes);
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
    use crate::PrincipalKind;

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

    // ── 新鲜度门测试 ──────────────────────────────────────────────────────

    /// 测试辅助：直接把会话的 last_auth 设为指定时间（模拟"很久前验签过"）。
    fn set_last_auth(store: &SessionStore, session_id: &str, last_auth: u64) {
        store.inner.write().get_mut(session_id).unwrap().last_auth = last_auth;
    }

    #[test]
    fn freshness_read_always_fresh_within_ttl() {
        // 读宽松：会话有效即放行，无论 last_auth 多旧
        let store = SessionStore::default();
        let s = store.issue(p("agent-1"));
        // 把 last_auth 推到很久以前（模拟上次验签很久）
        set_last_auth(&store, &s.id, 1);
        // 读仍应 Fresh（Read 窗口 None）
        assert_eq!(
            store.check_freshness(&s.id, OpSensitivity::Read),
            FreshnessResult::Fresh
        );
    }

    #[test]
    fn freshness_schema_stale_after_window() {
        // 用很短的 schema 窗口（1 秒）构造 store
        let policy = SessionPolicy {
            read_window_secs: None,
            write_window_secs: 60,
            schema_window_secs: 1,
        };
        let store = SessionStore::with_policy(3600, 16, policy);
        let s = store.issue(p("agent-1"));
        // last_auth 设为 35 分钟前，schema 窗口 1 秒 → Stale
        let now = now_secs();
        set_last_auth(&store, &s.id, now.saturating_sub(35 * 60));
        match store.check_freshness(&s.id, OpSensitivity::Schema) {
            FreshnessResult::Stale { window, .. } => assert_eq!(window, 1),
            other => panic!("35min-old signature + 1s schema window should be Stale, got {:?}", other),
        }
        // Write 窗口 60s，35min 也应 Stale
        assert!(matches!(
            store.check_freshness(&s.id, OpSensitivity::Write),
            FreshnessResult::Stale { .. }
        ));
    }

    #[test]
    fn freshness_schema_fresh_within_window() {
        let policy = SessionPolicy {
            read_window_secs: None,
            write_window_secs: 60,
            schema_window_secs: 3600, // 1 小时窗口
        };
        let store = SessionStore::with_policy(7200, 16, policy);
        let s = store.issue(p("agent-1"));
        // last_auth 设为 5 分钟前，schema 窗口 1 小时 → Fresh
        let now = now_secs();
        set_last_auth(&store, &s.id, now.saturating_sub(5 * 60));
        assert_eq!(
            store.check_freshness(&s.id, OpSensitivity::Schema),
            FreshnessResult::Fresh
        );
    }

    #[test]
    fn freshness_expired_when_session_missing() {
        let store = SessionStore::default();
        assert_eq!(
            store.check_freshness("pks_sess_bogus", OpSensitivity::Read),
            FreshnessResult::Expired
        );
    }

    #[test]
    fn refresh_auth_extends_window() {
        // refresh_auth 后，原本 Stale 的应变 Fresh
        let policy = SessionPolicy {
            read_window_secs: None,
            write_window_secs: 1,
            schema_window_secs: 1,
        };
        let store = SessionStore::with_policy(3600, 16, policy);
        let s = store.issue(p("agent-1"));
        // last_auth 推到很久以前 → Schema Stale
        let now = now_secs();
        set_last_auth(&store, &s.id, now.saturating_sub(35 * 60));
        assert!(matches!(
            store.check_freshness(&s.id, OpSensitivity::Schema),
            FreshnessResult::Stale { .. }
        ));
        // 模拟客户端重签 → refresh_auth 把 last_auth 刷到现在
        assert!(store.refresh_auth(&s.id));
        assert_eq!(
            store.check_freshness(&s.id, OpSensitivity::Schema),
            FreshnessResult::Fresh
        );
    }

    #[test]
    fn policy_default_windows() {
        let p = SessionPolicy::default();
        assert_eq!(p.window_for(OpSensitivity::Read), None);
        assert_eq!(p.window_for(OpSensitivity::Write), Some(30 * 60));
        assert_eq!(p.window_for(OpSensitivity::Schema), Some(10 * 60));
    }
}
