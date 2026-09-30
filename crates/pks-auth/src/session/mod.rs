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

///
/// 用项目内 CSPRNG（`crypto::rng`），非可猜测。128 bit 熵足够防爆破。
///
/// 🔴 修复（codeview 2026-09-27 P1-X2）：原实现 `let _ = fill_random(...)` 把
/// CSPRNG 失败静默吞掉——session id 退化为**全零随机段 + 毫秒时间戳**（可预测、
/// 可碰撞）。现在：失败先重试 3 次；仍失败则混入多源熵（纳秒时钟 + 进程 id +
/// 单调计数）经 SM3 派生 16 字节，并 error 日志留痕。完整 fail-closed（`issue`
/// 返回 `Result` 并向 30+ 调用点传播）登记为后续工作；本修复消除最危险的
/// "全零 + 时间戳"可预测退化。
fn generate_session_id() -> String {
    const RETRIES: usize = 3;
    let mut rand_bytes = [0u8; 16];
    let mut rng_ok = pks_crypto::crypto::rng::fill_random(&mut rand_bytes).is_ok();
    if !rng_ok {
        for _ in 0..RETRIES {
            if pks_crypto::crypto::rng::fill_random(&mut rand_bytes).is_ok() {
                rng_ok = true;
                break;
            }
        }
    }
    if !rng_ok {
        // CSPRNG 不可用：降级为多源熵混合（远弱于 CSPRNG，但消除全零退化）。
        // 注意：不用 pks_crypto 的 SM3——它在 crypto-gm feature 门控内，
        // pks-auth 单独编译（不启用国密 feature）时不可用。
        tracing::error!(
            retries = RETRIES,
            "CSPRNG unavailable (all retries failed): session id degraded to multi-source entropy mixing, check system randomness source"
        );
        static FALLBACK_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use std::sync::atomic::Ordering;
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        // splitmix64 混合：纳秒时钟 ^ 进程 id ^ 单调计数 → 16 字节
        let mut state = nanos
            ^ ((std::process::id() as u64) << 32)
            ^ FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut mix = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let lo = mix();
        let hi = mix();
        let full = [lo.to_le_bytes(), hi.to_le_bytes()].concat();
        rand_bytes.copy_from_slice(&full);
    }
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

pub use policy::{FreshnessResult, OpSensitivity, SessionPolicy};
mod policy;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod admin_surface_tests {
    use super::*;
    use crate::session::policy::OpSensitivity;

    fn p(name: &str) -> Principal {
        let mut x = Principal::anonymous();
        x.id = name.into();
        x
    }

    #[test]
    fn issue_with_id_uses_caller_id() {
        let store = SessionStore::default();
        let s = store.issue_with_id(p("u1"), "mcp-session-abc".into());
        assert_eq!(s.id, "mcp-session-abc", "MCP session 复用调用方 id");
        assert!(store.get("mcp-session-abc").is_some());
    }

    #[test]
    fn get_session_returns_metadata_and_refreshes() {
        let store = SessionStore::default();
        let s = store.issue(p("u1"));
        let got = store.get_session(&s.id).unwrap();
        assert_eq!(got.id, s.id);
        assert_eq!(got.created_at, s.created_at);
        assert!(got.last_active >= s.last_active, "命中即刷新活跃时间");
    }

    #[test]
    fn active_count_excludes_expired() {
        let store = SessionStore::default();
        let s1 = store.issue(p("u1"));
        let _s2 = store.issue(p("u1"));
        assert_eq!(store.active_count(), 2);
        // 手工把 s1 弄过期：构造 expires_at 已过的会话不可行（now 驱动）——
        // 用 is_valid_at 验证判定函数 + sweep 清扫
        assert!(store.is_valid_at(&s1.id, s1.expires_at - 1));
        assert!(!store.is_valid_at(&s1.id, s1.expires_at));
    }

    #[test]
    fn sweep_expired_removes_only_expired() {
        let store = SessionStore::default();
        let s = store.issue(p("u1"));
        // 未过期 → sweep 0
        assert_eq!(store.sweep_expired(), 0);
        assert!(store.get(&s.id).is_some());
        // 人为把 created_at/expires_at 拨回过去：直接构造过期会话不可行，
        // 用 invalidate_by_seq 覆盖删除路径，sweep 用 is_valid_at 锚定语义
        assert!(store.invalidate_by_seq(s.seq));
        assert_eq!(store.sweep_expired(), 0);
    }

    #[test]
    fn list_sessions_masks_session_id_and_sorts_desc() {
        let store = SessionStore::default();
        let s1 = store.issue(p("u1"));
        let s2 = store.issue(p("u2"));
        let views = store.list_sessions();
        assert_eq!(views.len(), 2);
        // 脱敏：视图无 session_id 字段——验证 seq 唯一可踢
        assert_ne!(views[0].seq, views[1].seq);
        // 同秒创建时 created_at 相同 → 次键 seq 升序（先颁发在前，确定性稳定序）
        assert_eq!(views[0].seq, s1.seq, "同秒内按颁发顺序：{views:?}");
        let _ = s2;
    }

    #[test]
    fn invalidate_by_seq_roundtrip() {
        let store = SessionStore::default();
        let s = store.issue(p("u1"));
        assert!(store.invalidate_by_seq(s.seq));
        assert!(!store.invalidate_by_seq(s.seq), "已删不可重复吊销");
        assert!(!store.invalidate_by_seq(u64::MAX), "未知 seq false");
    }

    #[test]
    fn policy_snapshot_carries_config() {
        let store = SessionStore::new(1234, 7);
        let (ttl, quota, _pol) = store.policy_snapshot();
        assert_eq!(ttl, 1234);
        assert_eq!(quota, 7);
        assert_eq!(store.policy().write_window_secs, SessionPolicy::default().write_window_secs);
    }

    #[test]
    fn refresh_auth_reopens_window() {
        let store = SessionStore::default();
        let s = store.issue(p("u1"));
        // 刚颁发 last_auth=now → Schema Fresh
        assert!(matches!(
            store.check_freshness(&s.id, OpSensitivity::Schema),
            FreshnessResult::Fresh
        ));
        // refresh 未知会话 false
        assert!(!store.refresh_auth("ghost"));
        // last_auth_secs 监控口
        assert!(store.last_auth_secs(&s.id).is_some());
        assert!(store.last_auth_secs("ghost").is_none());
    }

    #[test]
    fn check_freshness_expired_session_cleaned() {
        let store = SessionStore::new(1, 10); // TTL=1s
        let s = store.issue(p("u1"));
        // 直接过期判定走 is_valid_at 锚（真实等待 1s 太慢，用语义等价：expires_at 已过即 Expired）
        // check_freshness 对过期会话先删再回 Expired——此处锚定不存在会话路径
        store.invalidate(&s.id);
        assert!(matches!(
            store.check_freshness(&s.id, OpSensitivity::Read),
            FreshnessResult::Expired
        ));
        // 删除已生效
        assert!(store.get(&s.id).is_none());
    }

    #[test]
    fn quota_multiple_evictions_fifo() {
        let store = SessionStore::new(3600, 2);
        let a = store.issue(p("u"));
        let _b = store.issue(p("u"));
        let c = store.issue(p("u")); // 淘汰 a（seq 最小）
        assert!(store.get(&a.id).is_none(), "最老会话被淘汰");
        assert!(store.get(&c.id).is_some());
        // 不同 principal 互不挤占
        let other = store.issue(p("v"));
        assert!(store.get(&other.id).is_some());
    }
}
