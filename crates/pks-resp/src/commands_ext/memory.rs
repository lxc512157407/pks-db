//! maxmemory + 淘汰策略（BATCH-108）：CONFIG SET maxmemory / maxmemory-policy
//! 的真实执行面。
//!
//! # 语义（对齐 Redis，能力边界诚实登记）
//!
//! - `maxmemory`（字节，0 = 不限制）；`maxmemory-policy` 八种取值全接受：
//!   `noeviction` / `allkeys-random` / `allkeys-lru` / `allkeys-lfu` /
//!   `volatile-random` / `volatile-lru` / `volatile-lfu` / `volatile-ttl`。
//! - 写命令（内存增长类）执行前做闸门：超限且策略允许 → 按策略淘汰整 key
//!   （主键 + 结构键 + member/chunk 尾片 + TTL 键全清，走 `expire_delete`）；
//!   无淘汰策略（noeviction）或无可淘汰 key → 回 `-OOM ...`（Redis 原文）。
//! - **LRU/LFU 是近似**：引擎没有 per-key 访问统计，`*-lru` / `*-lfu` 按
//!   任意顺序选择牺牲者（与 random 同实现）；`volatile-ttl` 取 deadline
//!   最近的一个。这项差异在 README 边界列明示，不假装有真实 LRU 链表。
//!
//! # 内存口径（估算，明示）
//!
//! `used_memory` = Σ 引擎内全部记录 `(key.len + value.len + RECORD_OVERHEAD)`，
//! 覆盖 16 个 DB namespace（含内部 TTL 键/分片键/member 键——它们真占内存）。
//! 不是进程 RSS，也不是堆分配器口径；Redis 的 `used_memory` 同样是"分配器
//! 视角"而非 RSS，两者都只能是估算。
//!
//! # 增量化（避免每次写都全扫）
//!
//! `baseline`（上次全量精算值）+ `since_write`（此后累计的写入字节估算）=
//! 保守上界：删除/过期不会减 `since_write`，只会让估计偏高。估计低于上限时
//! 免扫；一旦超过上限立刻全量精算，精算后按策略淘汰并回写 baseline。

use super::*;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// 单条引擎记录的估算开销（键值以外的索引/元数据摊销，Redis 同类估算口径）。
pub(crate) const RECORD_OVERHEAD: usize = 32;

/// 淘汰策略（Redis 八种全收）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MaxmemoryPolicy {
    Noeviction,
    AllkeysRandom,
    AllkeysLru,
    AllkeysLfu,
    VolatileRandom,
    VolatileLru,
    VolatileLfu,
    VolatileTtl,
}

impl MaxmemoryPolicy {
    pub(crate) const ALL: [Self; 8] = [
        Self::Noeviction,
        Self::AllkeysRandom,
        Self::AllkeysLru,
        Self::AllkeysLfu,
        Self::VolatileRandom,
        Self::VolatileLru,
        Self::VolatileLfu,
        Self::VolatileTtl,
    ];

    pub(crate) fn parse(s: &str) -> Option<Self> {
        let s = s.to_ascii_lowercase();
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Noeviction => "noeviction",
            Self::AllkeysRandom => "allkeys-random",
            Self::AllkeysLru => "allkeys-lru",
            Self::AllkeysLfu => "allkeys-lfu",
            Self::VolatileRandom => "volatile-random",
            Self::VolatileLru => "volatile-lru",
            Self::VolatileLfu => "volatile-lfu",
            Self::VolatileTtl => "volatile-ttl",
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Noeviction => 0,
            Self::AllkeysRandom => 1,
            Self::AllkeysLru => 2,
            Self::AllkeysLfu => 3,
            Self::VolatileRandom => 4,
            Self::VolatileLru => 5,
            Self::VolatileLfu => 6,
            Self::VolatileTtl => 7,
        }
    }

    fn from_code(c: u8) -> Self {
        *Self::ALL.get(c as usize).unwrap_or(&Self::Noeviction)
    }

    /// volatile-* 只淘汰带 TTL 的 key。
    fn is_volatile(self) -> bool {
        matches!(
            self,
            Self::VolatileRandom | Self::VolatileLru | Self::VolatileLfu | Self::VolatileTtl
        )
    }
}

/// 服务器级内存配置（Arc 共享：CONFIG SET 对所有连接即时生效）。
#[derive(Debug)]
pub(crate) struct MemoryState {
    maxmemory: AtomicU64,
    policy: AtomicU8,
    /// 上次全量精算的 used_memory。
    baseline: AtomicU64,
    /// baseline 之后累计写入的字节估算（只增不减，保守上界）。
    since_write: AtomicU64,
    /// 上次全量精算时刻（ms；0 = 从未）。
    last_scan_ms: AtomicU64,
    /// 累计淘汰 key 数（INFO memory）。
    evicted_keys: AtomicU64,
}

impl Default for MemoryState {
    fn default() -> Self {
        Self {
            maxmemory: AtomicU64::new(0),
            policy: AtomicU8::new(MaxmemoryPolicy::Noeviction.code()),
            baseline: AtomicU64::new(0),
            since_write: AtomicU64::new(0),
            last_scan_ms: AtomicU64::new(0),
            evicted_keys: AtomicU64::new(0),
        }
    }
}

impl MemoryState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn maxmemory(&self) -> u64 {
        self.maxmemory.load(Ordering::Acquire)
    }

    /// 设置上限并作废累计估计（下次闸门全量精算）。
    pub(crate) fn set_maxmemory(&self, bytes: u64) {
        self.maxmemory.store(bytes, Ordering::Release);
        self.baseline.store(0, Ordering::Release);
        self.since_write.store(0, Ordering::Release);
        self.last_scan_ms.store(0, Ordering::Release);
    }

    pub(crate) fn policy(&self) -> MaxmemoryPolicy {
        MaxmemoryPolicy::from_code(self.policy.load(Ordering::Acquire))
    }

    pub(crate) fn set_policy(&self, p: MaxmemoryPolicy) {
        self.policy.store(p.code(), Ordering::Release);
    }

    pub(crate) fn evicted_keys(&self) -> u64 {
        self.evicted_keys.load(Ordering::Relaxed)
    }

    /// 当前保守估计（baseline + 累计写入）。
    pub(crate) fn used_estimate(&self) -> u64 {
        self.baseline
            .load(Ordering::Relaxed)
            .saturating_add(self.since_write.load(Ordering::Relaxed))
    }
}

/// Redis 风格内存大小解析（`1024` / `100kb` / `100mb` / `1gb`，1024 进制；
/// 与 Redis `memtoll` 一致）。负数/空串/未知单位/溢出 → None。
pub(crate) fn parse_memory_arg(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(s.len());
    let (digits, suffix) = s.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let mult: u64 = match suffix.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" => 1024,
        "m" | "mb" => 1024 * 1024,
        "g" | "gb" => 1024 * 1024 * 1024,
        _ => return None,
    };
    n.checked_mul(mult)
}

/// 可能增长内存的写命令集合（只用于闸门判定；DEL/EXPIRE/读取类不在内——
/// Redis 语义：超限时允许删除与读取，只拦增长）。
pub(crate) fn is_memory_growth_cmd(name: &str) -> bool {
    matches!(
        name,
        "set"
            | "setnx"
            | "setex"
            | "psetex"
            | "mset"
            | "msetnx"
            | "append"
            | "setrange"
            | "getset"
            | "incr"
            | "decr"
            | "incrby"
            | "decrby"
            | "incrbyfloat"
            | "hset"
            | "hmset"
            | "hsetnx"
            | "hincrby"
            | "hincrbyfloat"
            | "lpush"
            | "rpush"
            | "lpushx"
            | "rpushx"
            | "lset"
            | "linsert"
            | "rpoplpush"
            | "lmove"
            | "sadd"
            | "smove"
            | "sinterstore"
            | "sunionstore"
            | "sdiffstore"
            | "zadd"
            | "zincrby"
            | "rename"
            | "renamenx"
            | "copy"
            | "move"
    )
}

/// 单次写的字节估算（参数总长 + 每条记录开销；偏保守，早触发淘汰）。
fn estimate_write_bytes(rest: &[Vec<u8>]) -> u64 {
    rest.iter()
        .map(|a| a.len().saturating_add(RECORD_OVERHEAD) as u64)
        .fold(0u64, |acc, v| acc.saturating_add(v))
}

/// 一个 user key 的内存估算（跨 string/结构/分片/member/TTL 记录合并）。
struct KeyUsage {
    db: u8,
    key: Vec<u8>,
    bytes: u64,
    has_ttl: bool,
    deadline_ms: u64,
}

/// 全量快照：总 used_memory + 每个 user key 的估算占用。
/// 一次 `engine.iter` 扫描同时产出两个口径（键/值/内部键都在内）。
fn usage_snapshot(h: &crate::handlers::RespHandler) -> (u64, Vec<KeyUsage>) {
    use std::collections::HashMap;
    let mut total = 0u64;
    let mut per_key: HashMap<(u8, Vec<u8>), u64> = HashMap::new();
    for (db, ns) in crate::handlers::DB_NS.iter().enumerate() {
        let Ok(pairs) = h.engine.iter(ns) else {
            continue;
        };
        for (k, v) in pairs {
            let rec = (k.len() + v.len() + RECORD_OVERHEAD) as u64;
            total = total.saturating_add(rec);
            // user key 还原（与 user_visible_keys 同款布局知识）：
            // - 0x01..=0x04 TAG 前缀：chunk 尾片 0x1f / member 键 0x1e 截断
            // - 0x05 TAG_TTL：剥前缀
            // - 其余：string 主键原样
            let user: Vec<u8> = match k.first() {
                Some(&tag) if (1..=4).contains(&tag) => {
                    let rest = &k[1..];
                    match rest
                        .iter()
                        .position(|&b| b == stru::MEMBER_SEP || b == stru::CHUNK_SEP)
                    {
                        Some(pos) => rest[..pos].to_vec(),
                        None => rest.to_vec(),
                    }
                }
                Some(&stru::TAG_TTL) => k[1..].to_vec(),
                _ => k.clone(),
            };
            *per_key.entry((db as u8, user)).or_insert(0) += rec;
        }
    }
    let idx = h.ttl_index.read();
    let mut cands = Vec::with_capacity(per_key.len());
    for ((db, key), bytes) in per_key {
        let deadline = idx.get(&db).and_then(|m| m.get(&key)).copied();
        cands.push(KeyUsage {
            db,
            key,
            bytes,
            has_ttl: deadline.is_some(),
            deadline_ms: deadline.unwrap_or(0),
        });
    }
    (total, cands)
}

/// 选择牺牲者（注释见模块头：LRU/LFU 是近似 = 任意顺序）。
fn select_victim(
    cands: &mut Vec<KeyUsage>,
    policy: MaxmemoryPolicy,
) -> Option<KeyUsage> {
    match policy {
        MaxmemoryPolicy::Noeviction => None,
        MaxmemoryPolicy::VolatileTtl => {
            let (i, _) = cands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.has_ttl)
                .min_by_key(|(_, c)| c.deadline_ms)?;
            Some(cands.swap_remove(i))
        }
        p if p.is_volatile() => {
            let i = cands.iter().position(|c| c.has_ttl)?;
            Some(cands.swap_remove(i))
        }
        _ => {
            if cands.is_empty() {
                None
            } else {
                Some(cands.swap_remove(0))
            }
        }
    }
}

fn oom_reply() -> Reply {
    // Redis 原文（无 ERR 前缀——错误类别就是 OOM）
    Reply::Error("OOM command not allowed when used memory > 'maxmemory'.".into())
}

/// 写命令闸门：超限按策略淘汰；无淘汰空间回 OOM。
/// 返回 Some(reply) = 命令不得执行（OOM）；None = 放行。
pub(crate) fn memory_gate(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Option<Reply> {
    let max = h.mem.maxmemory();
    if max == 0 || !is_memory_growth_cmd(name) {
        return None;
    }
    let write = estimate_write_bytes(rest);
    if h.mem.used_estimate().saturating_add(write) <= max {
        h.mem.since_write.fetch_add(write, Ordering::Relaxed);
        return None;
    }
    // 估计越线 → 全量精算（删除/过期会让估计偏高，精算后常常仍放行）
    let (mut actual, mut cands) = usage_snapshot(h);
    h.mem.last_scan_ms.store(stru::now_ms(), Ordering::Relaxed);
    if actual.saturating_add(write) <= max {
        h.mem.baseline.store(actual, Ordering::Relaxed);
        h.mem.since_write.store(write, Ordering::Relaxed);
        return None;
    }
    if h.mem.policy() == MaxmemoryPolicy::Noeviction {
        h.mem.baseline.store(actual, Ordering::Relaxed);
        h.mem.since_write.store(0, Ordering::Relaxed);
        return Some(oom_reply());
    }
    let mut evicted = 0u64;
    while actual.saturating_add(write) > max {
        let Some(victim) = select_victim(&mut cands, h.mem.policy()) else {
            break;
        };
        // 整 key 级联删除（主键 + 结构键 + 尾片 + member + TTL 索引）
        expire_delete(h, victim.db, &victim.key);
        actual = actual.saturating_sub(victim.bytes);
        evicted += 1;
    }
    h.mem.evicted_keys.fetch_add(evicted, Ordering::Relaxed);
    h.mem.baseline.store(actual, Ordering::Relaxed);
    h.mem.since_write.store(write, Ordering::Relaxed);
    if actual.saturating_add(write) > max {
        // 淘汰空间不足（如 volatile 策略下没有带 TTL 的 key）
        return Some(oom_reply());
    }
    None
}

/// INFO memory 段的真实值（INFO 是低频读，直接全量精算）。
pub(crate) fn info_memory_lines(h: &crate::handlers::RespHandler) -> String {
    let (used, _) = usage_snapshot(h);
    h.mem.baseline.store(used, Ordering::Relaxed);
    h.mem.since_write.store(0, Ordering::Relaxed);
    let max = h.mem.maxmemory();
    let mut out = String::with_capacity(160);
    out.push_str("# Memory\r\n");
    out.push_str(&format!("used_memory:{used}\r\n"));
    out.push_str(&format!("used_memory_human:{}\r\n", human_bytes(used)));
    out.push_str(&format!("maxmemory:{max}\r\n"));
    out.push_str(&format!("maxmemory_human:{}\r\n", human_bytes(max)));
    out.push_str(&format!(
        "maxmemory_policy:{}\r\n",
        h.mem.policy().as_str()
    ));
    out.push_str(&format!("evicted_keys:{}\r\n", h.mem.evicted_keys()));
    out
}

/// Redis INFO 风格人类可读字节（1024 进制，两位小数）。
pub(crate) fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "K", "M", "G"];
    if n < 1024 {
        return format!("{n}B");
    }
    let mut v = n as f64;
    let mut u = 0usize;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.2}{}", UNITS[u])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_memory_suffixes() {
        assert_eq!(parse_memory_arg("0"), Some(0));
        assert_eq!(parse_memory_arg("1024"), Some(1024));
        assert_eq!(parse_memory_arg("1k"), Some(1024));
        assert_eq!(parse_memory_arg("100kb"), Some(100 * 1024));
        assert_eq!(parse_memory_arg("100MB"), Some(100 * 1024 * 1024));
        assert_eq!(parse_memory_arg("1gb"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_memory_arg("1tb"), None);
        assert_eq!(parse_memory_arg("-1"), None);
        assert_eq!(parse_memory_arg("abc"), None);
        assert_eq!(parse_memory_arg(""), None);
        assert_eq!(parse_memory_arg("18446744073709551615gb"), None); // 溢出
    }

    #[test]
    fn policy_names_roundtrip() {
        for p in MaxmemoryPolicy::ALL {
            assert_eq!(MaxmemoryPolicy::parse(p.as_str()), Some(p));
        }
        assert_eq!(MaxmemoryPolicy::parse("no-eviction"), None);
    }

    #[test]
    fn growth_cmd_classification() {
        assert!(is_memory_growth_cmd("set"));
        assert!(is_memory_growth_cmd("zadd"));
        assert!(!is_memory_growth_cmd("del"));
        assert!(!is_memory_growth_cmd("get"));
        assert!(!is_memory_growth_cmd("expire"));
    }
}
