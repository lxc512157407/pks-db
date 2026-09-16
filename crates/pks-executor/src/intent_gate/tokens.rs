//! confirm_token 仓（DSQP v1.6 §10.3.16 L2 挑战-响应，plan37 S1）。
//!
//! ADR-039 确认链加固全量落地：
//! - **指纹含 `meta.why` 原值**：确认期间换标签（即使同样命中策略）→ CONFIRM_INVALID；
//! - **原子 test-and-set**：并发确认恰好一个成功，败者按「并发竞争败者」作废留痕；
//! - **主体作用域隔离**：发放/消费/作废按认证主体分域，跨主体呈现等价于不存在
//!   （复用 task-local `principal_ctx` 口径，无认证部署取常量退化）；
//! - **TTL**：默认 5 分钟（spec RECOMMENDED），过期 → CONFIRM_INVALID。

use std::collections::HashMap;
use std::sync::{ Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};



/// token 默认 TTL（秒）。spec §10.3.16：5 分钟（RECOMMENDED）。
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 5 * 60;

/// 无认证部署的主体常量（ADR-039：隔离自然退化）。
pub const ANONYMOUS_SUBJECT: &str = "__anonymous__";

/// token 消费结果。
#[derive(Debug, Clone, PartialEq)]
pub enum ConsumeResult {
    /// 消费成功（指纹匹配 + 未过期 + 未消费 + 同主体）。
    Consumed,
    /// 拒绝原因（指纹不符 / 已消费 / 过期 / 跨主体）。
    Rejected(TokenRejectReason),
}

/// token 拒绝原因（审计「invalidated」事件的失效原因枚举，ADR-039）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRejectReason {
    /// 指纹不符（改 filters / 改 data / 换 meta.why）。
    FingerprintMismatch,
    /// 已消费（一次性）。
    AlreadyConsumed,
    /// TTL 过期。
    Expired,
    /// 跨主体（另一作用域内不存在该 token）。
    CrossSubject,
    /// token 不存在（从未发放 / 已作废清除）。
    Unknown,
}

impl TokenRejectReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FingerprintMismatch => "fingerprint_mismatch",
            Self::AlreadyConsumed => "already_consumed",
            Self::Expired => "expired",
            Self::CrossSubject => "cross_subject",
            Self::Unknown => "unknown",
        }
    }
}

/// 单条 token 记录。
#[derive(Debug, Clone)]
struct TokenEntry {
    /// 绑定的操作全值指纹（SHA-256，见 [`operation_fingerprint`]）。
    fingerprint: String,
    /// 发放主体（principal.id；无认证 = [`ANONYMOUS_SUBJECT`]）。
    subject: String,
    /// 影响快照（TOCTOU 复核基线：estimated_rows 等，原样保存供 recheck）。
    impact: Value,
    issued_at: Instant,
    /// 发放时刻（Unix 秒）——指纹成分 issued_at 的稳定回源
    /// （重放校验必须用首发时刻重算指纹，不能用当前时刻）。
    issued_at_unix: u64,
    expires_at: Instant,
    /// 原子消费位：Mutex 临界区内 check-and-set，并发恰好一个成功。
    consumed: bool,
}

/// 进程内 token 仓（单机/leader 本地判定；与幂等缓存同语义，
/// 多节点共享留待 Raft 复制期——plan37 已知限制登记）。
///
/// 容量有界：LRU 语义用「插入时清扫过期项」近似（token 全部短 TTL，
/// 过期清扫即主要的驱逐压力来源；超上限按最旧发放时间淘汰）。
pub struct ConfirmTokenRegistry {
    inner: Mutex<HashMap<String, TokenEntry>>,
    ttl: Duration,
    /// 软上限（防策略表滥用刷 token 涨内存）。
    max_entries: usize,
}

impl Default for ConfirmTokenRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_TOKEN_TTL_SECS, 10_000)
    }
}

impl ConfirmTokenRegistry {
    pub fn new(ttl_secs: u64, max_entries: usize) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            ttl: Duration::from_secs(ttl_secs.max(1)),
            max_entries: max_entries.max(1),
        }
    }

    /// TTL（秒）——幂等 pending 缓存对齐用（spec：缓存 TTL 与 token TTL 一致）。
    pub fn ttl_secs(&self) -> u64 {
        self.ttl.as_secs()
    }

    /// 发放 token：随机前缀 + 指纹摘要。返回 (token, expires_at Unix 秒)。
    /// `fingerprint` 的 issued_at 成分必须用返回对的第三参（或
    /// [`Self::issued_at_unix_of`]）——重放校验需同值重算。
    pub fn issue(
        &self,
        subject: &str,
        fingerprint: &str,
        impact: Value,
    ) -> (String, u64) {
        let now = Instant::now();
        let expires = now + self.ttl;
        let issued_unix = unix_now();
        let token = format!(
            "ctk_{}_{:016x}",
            fingerprint_hash_prefix(fingerprint),
            nanos_entropy()
        );
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.evict_expired(&mut guard, now);
        // 软上限：超限按最旧发放淘汰（token 是短命对象，正常流量到不了上限）
        if guard.len() >= self.max_entries
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, e)| e.issued_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        guard.insert(
            token.clone(),
            TokenEntry {
                fingerprint: fingerprint.to_string(),
                subject: subject.to_string(),
                impact,
                issued_at: now,
                issued_at_unix: issued_unix,
                expires_at: expires,
                consumed: false,
            },
        );
        (token, issued_unix + self.ttl.as_secs())
    }

    /// token 的发放时刻（Unix 秒）——重放方重算指纹的 issued_at 成分取此处，
    /// 保证跨秒重放指纹稳定。仅同主体可见（跨主体返回 None）。
    pub fn issued_at_unix_of(&self, token: &str, subject: &str) -> Option<u64> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(token)
            .filter(|e| e.subject == subject)
            .map(|e| e.issued_at_unix)
    }

    /// 消费 token：原子 test-and-set（指纹 + 主体 + TTL 三校验后置 consumed）。
    ///
    /// 并发同 token 确认恰好一个 [`ConsumeResult::Consumed`]；
    /// 败者/无效各按 [`TokenRejectReason`] 返回（调用方记 invalidated 审计）。
    pub fn consume(&self, token: &str, subject: &str, fingerprint: &str) -> ConsumeResult {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 过期判定先行（清扫前）：调用方看到 Expired 而非 Unknown（审计归因依赖）
        let was_expired = guard
            .get(token)
            .is_some_and(|e| now >= e.expires_at);
        self.evict_expired(&mut guard, now);
        let Some(entry) = guard.get_mut(token) else {
            return ConsumeResult::Rejected(if was_expired {
                TokenRejectReason::Expired
            } else {
                TokenRejectReason::Unknown
            });
        };
        if entry.subject != subject {
            // 跨主体：不暴露存在性（等同 Unknown 语义对外，但审计可区分）
            return ConsumeResult::Rejected(TokenRejectReason::CrossSubject);
        }
        if entry.consumed {
            return ConsumeResult::Rejected(TokenRejectReason::AlreadyConsumed);
        }
        if entry.fingerprint != fingerprint {
            return ConsumeResult::Rejected(TokenRejectReason::FingerprintMismatch);
        }
        if now >= entry.expires_at {
            return ConsumeResult::Rejected(TokenRejectReason::Expired);
        }
        entry.consumed = true;
        ConsumeResult::Consumed
    }

    /// 查询 token 的影响快照（TOCTOU recheck 基线）；仅同主体可见。
    pub fn impact_snapshot(&self, token: &str, subject: &str) -> Option<Value> {
        let now = Instant::now();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(token).and_then(|e| {
            (e.subject == subject && !e.consumed && now < e.expires_at)
                .then(|| e.impact.clone())
        })
    }

    /// 作废 token（TOCTOU 超容差时显式失效）。
    pub fn invalidate(&self, token: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(token);
    }

    fn evict_expired(&self, map: &mut HashMap<String, TokenEntry>, now: Instant) {
        let _ = self;
        map.retain(|_, e| now < e.expires_at);
    }
}

/// 操作全值指纹（spec §10.3.16 + ADR-039）：
/// SHA-256(规范化序列化(`operation`, `table`, `filters`/`action`/`params` 全值,
/// `meta.why` 原值, `estimated_rows`, `issued_at`))。
///
/// 键名递归排序 + 标准 JSON 序列化（值参与哈希，禁止忽略值）。
/// `issued_at` 由调用方传入（同秒内多次发放的同形操作指纹一致——
/// token 唯一性由随机前缀保证，指纹只负责绑定语义）。
pub fn operation_fingerprint(
    operation: &str,
    table: &str,
    payload: &Value,
    meta_why: Option<&str>,
    estimated_rows: u64,
    issued_at_unix: u64,
) -> String {
    let canonical = json!({
        "operation": operation,
        "table": table,
        "payload": canonicalize(payload),
        "meta_why": meta_why,
        "estimated_rows": estimated_rows,
        "issued_at": issued_at_unix,
    });
    let serialized = serde_json::to_string(&canonicalize(&canonical))
        .unwrap_or_else(|_| canonical.to_string());
    sha256_hex(serialized.as_bytes())
}

/// 键名递归排序的规范化 JSON（对象键排序；数组保序）。
pub fn canonicalize(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::with_capacity(keys.len());
            for k in keys {
                out.insert(k.clone(), canonicalize(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize).collect()),
        other => other.clone(),
    }
}

fn fingerprint_hash_prefix(fingerprint: &str) -> u64 {
    // 8 hex chars of the fingerprint itself — token 前缀可读可定位
    let mut acc: u64 = 0xcbf29ce484222325;
    for b in fingerprint.bytes() {
        acc ^= b as u64;
        acc = acc.wrapping_mul(0x100000001b3);
    }
    acc & 0xffff_ffff
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn nanos_entropy() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or(0);
    // 进程内地址熵混合计数器：单机 token 唯一性足够
    // （不做密码学随机——token 不承担不可猜测性，承担一次性 + 指纹绑定）
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    nanos ^ (c.wrapping_mul(0x9E3779B97F4A7C15)) ^ (&COUNTER as *const _ as u64)
}

fn sha256_hex(data: &[u8]) -> String {
    // 与审计链 crypto-gm 关时的同款回退（sha2 已在 deps，backup_ops/audit_log 同款用法）
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut s = String::with_capacity(out.len() * 2);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(s, "{:02x}", b);
    }
    s
}


#[cfg(test)]
mod token_registry_tests {
    use super::*;

    fn registry() -> ConfirmTokenRegistry {
        ConfirmTokenRegistry::new(300, 128)
    }

    #[test]
    fn issue_and_consume_roundtrip() {
        let r = registry();
        let (token, _) = r.issue("alice", "fp1", json!({"rows": 10}));
        assert!(token.starts_with("ctk_"), "token 前缀: {token}");
        assert_eq!(
            r.consume(&token, "alice", "fp1"),
            ConsumeResult::Consumed,
            "首发指纹同主体消费成功"
        );
        // 一次性：二次消费 AlreadyConsumed
        assert_eq!(
            r.consume(&token, "alice", "fp1"),
            ConsumeResult::Rejected(TokenRejectReason::AlreadyConsumed)
        );
    }

    #[test]
    fn consume_fingerprint_mismatch_rejected() {
        let r = registry();
        let (token, _) = r.issue("alice", "fp1", Value::Null);
        assert_eq!(
            r.consume(&token, "alice", "fp2"),
            ConsumeResult::Rejected(TokenRejectReason::FingerprintMismatch)
        );
    }

    #[test]
    fn consume_cross_subject_rejected() {
        let r = registry();
        let (token, _) = r.issue("alice", "fp1", Value::Null);
        assert_eq!(
            r.consume(&token, "bob", "fp1"),
            ConsumeResult::Rejected(TokenRejectReason::CrossSubject)
        );
    }

    #[test]
    fn consume_unknown_token_rejected() {
        let r = registry();
        assert_eq!(
            r.consume("ctk_nonexistent", "alice", "fp"),
            ConsumeResult::Rejected(TokenRejectReason::Unknown)
        );
    }

    #[test]
    fn ttl_expiry_rejected() {
        // TTL 下限 clamp 到 1 秒（new 的 ttl_secs.max(1) 防呆）——等待过期
        let r = ConfirmTokenRegistry::new(1, 16);
        assert_eq!(r.ttl_secs(), 1);
        let (token, _) = r.issue("alice", "fp", Value::Null);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(
            r.consume(&token, "alice", "fp"),
            ConsumeResult::Rejected(TokenRejectReason::Expired),
            "过期 token 拒（清扫后归因 Expired 而非 Unknown）"
        );
    }

    #[test]
    fn invalidate_makes_token_unknown() {
        let r = registry();
        let (token, _) = r.issue("alice", "fp", Value::Null);
        r.invalidate(&token);
        assert_eq!(
            r.consume(&token, "alice", "fp"),
            ConsumeResult::Rejected(TokenRejectReason::Unknown)
        );
    }

    #[test]
    fn impact_snapshot_and_issued_at_visibility() {
        let r = registry();
        let (token, _) = r.issue("alice", "fp", json!({"rows": 42}));
        // 同主体可见
        let snap = r.impact_snapshot(&token, "alice").unwrap();
        assert_eq!(snap["rows"], json!(42));
        assert!(r.issued_at_unix_of(&token, "alice").is_some());
        // 跨主体不可见
        assert!(r.impact_snapshot(&token, "bob").is_none());
        assert!(r.issued_at_unix_of(&token, "bob").is_none());
        // 消费后快照不可见（TOCTOU 基线随消费失效）
        let _ = r.consume(&token, "alice", "fp");
        assert!(r.impact_snapshot(&token, "alice").is_none());
    }

    #[test]
    fn soft_cap_evicts_oldest() {
        let r = ConfirmTokenRegistry::new(300, 3);
        let (t1, _) = r.issue("s", "fp1", Value::Null);
        let _ = r.issue("s", "fp2", Value::Null);
        let _ = r.issue("s", "fp3", Value::Null);
        let _ = r.issue("s", "fp4", Value::Null); // 触发淘汰最旧（t1）
        assert_eq!(
            r.consume(&t1, "s", "fp1"),
            ConsumeResult::Rejected(TokenRejectReason::Unknown),
            "软上限淘汰最旧 token"
        );
    }

    #[test]
    fn reject_reason_strings() {
        assert_eq!(TokenRejectReason::FingerprintMismatch.as_str(), "fingerprint_mismatch");
        assert_eq!(TokenRejectReason::AlreadyConsumed.as_str(), "already_consumed");
        assert_eq!(TokenRejectReason::Expired.as_str(), "expired");
        assert_eq!(TokenRejectReason::CrossSubject.as_str(), "cross_subject");
        assert_eq!(TokenRejectReason::Unknown.as_str(), "unknown");
    }
}
