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
//! - **LRU/LFU 真实化（BATCH-126）**：`RespHandler::dispatch` 对真正执行的
//!   按 key 寻址命令记账（`AccessStats`：last_ms 时钟 + freq 计数，挂
//!   Arc 共享的 MemoryState ⇒ 跨连接可见，同 Redis 语义）；`*-lru` 淘汰
//!   last_ms 最小者、`*-lfu` 淘汰 freq 最小者，**无统计的 key 按最冷处理**。
//!   与 Redis 的差异（诚实登记）：LFU 计数为单调递增 u32（无 8-bit 饱和 +
//!   概率衰减），LRU 时钟为毫秒时间戳（非 24-bit 相对时钟）——排序语义等价，
//!   只是刻度不同。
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

/// per-key 访问统计（BATCH-126：LRU 时钟 + LFU 频率）。
///
/// 挂 `MemoryState`（Arc 跨连接共享）= Redis 语义：LRU/LFU 元数据属于键本身，
/// 任一连接访问都对全局淘汰可见。按 db 分桶（`HashMap<u8, HashMap<Vec<u8>, _>>`）
/// 让 `get(&[u8])` 走 `Borrow<[u8]>` 零分配查询（不构造临时 (db, Vec)）。
///
/// 未出现过的 key（无统计）按最冷处理：last_ms=0 / freq=0。
#[derive(Debug, Default)]
pub(crate) struct AccessStats {
    inner: parking_lot::Mutex<
        std::collections::HashMap<u8, std::collections::HashMap<Vec<u8>, AccessStat>>,
    >,
}

#[derive(Clone, Copy, Debug)]
struct AccessStat {
    last_ms: u64,
    freq: u32,
}

impl AccessStats {
    /// 记一次访问（时钟更新 + 频率 +1，饱和不溢出）。
    pub(crate) fn touch(&self, db: u8, key: &[u8]) {
        let now = stru::now_ms();
        let mut guard = self.inner.lock();
        let e = guard.entry(db).or_default().entry(key.to_vec()).or_insert(AccessStat {
            last_ms: 0,
            freq: 0,
        });
        e.last_ms = now;
        e.freq = e.freq.saturating_add(1);
    }

    /// (last_ms, freq)；无记录 ⇒ (0, 0)（最冷）。
    pub(crate) fn get(&self, db: u8, key: &[u8]) -> (u64, u32) {
        let guard = self.inner.lock();
        guard
            .get(&db)
            .and_then(|m| m.get(key))
            .map(|s| (s.last_ms, s.freq))
            .unwrap_or((0, 0))
    }

    /// 淘汰/过期删除后摘除。
    pub(crate) fn remove(&self, db: u8, key: &[u8]) {
        let mut guard = self.inner.lock();
        if let Some(m) = guard.get_mut(&db) {
            m.remove(key);
        }
    }

    /// 清空（FLUSHALL；FLUSHDB 由调用方按 db 保留其它桶）。
    pub(crate) fn clear(&self) {
        self.inner.lock().clear();
    }

    /// FLUSHDB：只摘当前 db 桶。
    pub(crate) fn clear_db(&self, db: u8) {
        self.inner.lock().remove(&db);
    }

    /// 剪除不在存活集里的幽灵条目（key 已被 DEL/FLUSH 且从未参与淘汰）——
    /// 防统计表随历史键无限增长。仅在淘汰路径（本身已是全量精算）调用。
    pub(crate) fn retain_live(
        &self,
        live: &std::collections::HashSet<(u8, Vec<u8>)>,
    ) {
        self.inner
            .lock()
            .retain(|db, m| {
                m.retain(|k, _| live.contains(&(*db, k.clone())));
                !m.is_empty()
            });
    }

    /// 统计条目数（INFO/测试观测用）。
    pub(crate) fn len(&self) -> usize {
        self.inner.lock().values().map(|m| m.len()).sum()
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
    /// per-key 访问统计（BATCH-126；LRU/LFU 选择器数据源）。
    access: AccessStats,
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
            access: AccessStats::default(),
        }
    }
}

impl MemoryState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 记一次 key 访问（dispatch 埋点；BATCH-126）。
    pub(crate) fn access_touch(&self, db: u8, key: &[u8]) {
        self.access.touch(db, key);
    }

    /// (last_ms, freq) 读取（淘汰选择器）。
    pub(crate) fn access_get(&self, db: u8, key: &[u8]) -> (u64, u32) {
        self.access.get(db, key)
    }

    /// 摘除统计（淘汰/FLUSH 路径）。
    pub(crate) fn access_remove(&self, db: u8, key: &[u8]) {
        self.access.remove(db, key);
    }

    pub(crate) fn access_clear(&self) {
        self.access.clear();
    }

    pub(crate) fn access_clear_db(&self, db: u8) {
        self.access.clear_db(db);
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
            // BATCH-129/130：bitmap 与 HLL 都是 string 写面（会增长值体积）
            | "setbit"
            | "bitop"
            | "pfadd"
            | "pfmerge"
            // BATCH-138：Stream 追加/删改都改整体字节量（xdel/xtrim 只删不增，
            // 收录仅为口径完整——估算偏保守早触发淘汰，符合该闸门取向）
            | "xadd"
            | "xdel"
            | "xtrim"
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

/// 会改动 user key 的命令面（BATCH-132 WATCH CAS 版本戳用）——比
/// `is_memory_growth_cmd` 宽：删除/弹出/TTL 变更/位图/HLL 写也算写。
pub(crate) fn is_key_write_cmd(name: &str) -> bool {
    is_memory_growth_cmd(name)
        || matches!(
            name,
            "del"
                | "unlink"
                | "expire"
                | "pexpire"
                | "persist"
                | "lpop"
                | "rpop"
                | "blpop"
                | "brpop"
                | "spop"
                | "srem"
                | "zrem"
                | "zremrangebyrank"
                | "zremrangebyscore"
                | "zpopmin"
                | "zpopmax"
                | "hdel"
                | "lrem"
                | "ltrim"
                | "lset"
                | "linsert"
                | "setbit"
                | "bitop"
                | "pfadd"
                | "pfmerge"
                | "getdel"
        )
}

/// 命令访问的 user key（BATCH-126 访问统计埋点）。
///
/// 只覆盖**按 key 寻址的命令**；扫描类（KEYS/SCAN/RANDOMKEY）、连接/服务器类
///（PING/INFO/CONFIG/MULTI/SUBSCRIBE/FLUSH*…）不构成单 key 访问，不记账——
/// Redis 同语义（这些命令不刷新任何 key 的 LRU 时钟）。`WATCH` 在本实现中
/// 显式拒绝（不做 CAS），不记账。
///
/// 分类依据 = `dispatch.rs` 各命令分支的参数语义。新增命令若为无 key 形态，
/// 须补进 `NO_KEY`；其余默认按「首参数即 key」处理（与数据命令惯例一致）。
pub(crate) fn touched_keys<'a>(name: &str, rest: &'a [Vec<u8>]) -> Vec<&'a [u8]> {
    const NO_KEY: &[&str] = &[
        "auth", "client", "config", "dbsize", "discard", "exec", "flushall", "flushdb",
        "info", "keys", "multi", "ping", "echo", "select", "command", "quit", "shutdown",
        "time", "scan", "randomkey", "publish", "pubsub", "subscribe", "unsubscribe",
        "psubscribe", "punsubscribe", "watch",
    ];
    // 全部参数都是 key：DEL/UNLINK/TOUCH/EXISTS/MGET + 集合聚合/STORE 族
    //（STORE 的目标 key 同属访问面）。
    const ALL_ARGS: &[&str] = &[
        "del", "unlink", "touch", "exists", "mget", "sdiff", "sinter", "sunion",
        "sdiffstore", "sinterstore", "sunionstore",
    ];
    // 源/目标双 key：两个都得记账（RENAME/COPY/LMOVE/RPOPLPUSH/SMOVE）。
    const TWO_KEYS: &[&str] = &["rename", "renamenx", "copy", "lmove", "rpoplpush", "smove"];
    // 键值交替：偶数下标是 key（MSET/MSETNX）。
    const KEY_VALUE_PAIRS: &[&str] = &["mset", "msetnx"];
    // 末参是 timeout 而非 key（BATCH-131：BLPOP/BRPOP key [key...] timeout）。
    const LAST_ARG_TIMEOUT: &[&str] = &["blpop", "brpop"];

    if NO_KEY.contains(&name) {
        Vec::new()
    } else if LAST_ARG_TIMEOUT.contains(&name) {
        rest.get(..rest.len().saturating_sub(1))
            .map(|ks| ks.iter().map(|k| k.as_slice()).collect())
            .unwrap_or_default()
    } else if ALL_ARGS.contains(&name) {
        rest.iter().map(|k| k.as_slice()).collect()
    } else if TWO_KEYS.contains(&name) {
        rest.iter().take(2).map(|k| k.as_slice()).collect()
    } else if name == "xread" || name == "xreadgroup" {
        // XREAD：STREAMS 关键字之后前半段是 key 列表（后半段是对应 ID）
        match rest.iter().position(|a| a.eq_ignore_ascii_case(b"streams")) {
            Some(p) => {
                let n = (rest.len() - p - 1) / 2;
                rest[p + 1..p + 1 + n].iter().map(|k| k.as_slice()).collect()
            }
            None => Vec::new(),
        }
    } else if KEY_VALUE_PAIRS.contains(&name) {
        rest.iter().step_by(2).map(|k| k.as_slice()).collect()
    } else {
        // 默认单 key = 首参数（GET/SET/EXPIRE/H*/L*/S*/Z*/INCR 族/MOVE…）。
        rest.first().map(|k| vec![k.as_slice()]).unwrap_or_default()
    }
}

/// 单次写的字节估算（参数总长 + 每条记录开销；偏保守，早触发淘汰）。
fn estimate_write_bytes(rest: &[Vec<u8>]) -> u64 {
    rest.iter()
        .map(|a| a.len().saturating_add(RECORD_OVERHEAD) as u64)
        .fold(0u64, |acc, v| acc.saturating_add(v))
}

/// 一个 user key 的内存估算（跨 string/结构/分片/member/TTL 记录合并）。
/// `last_ms`/`freq` 来自 `AccessStats`（BATCH-126；无记录 = 0/0 = 最冷）。
#[derive(Clone)]
struct KeyUsage {
    db: u8,
    key: Vec<u8>,
    bytes: u64,
    has_ttl: bool,
    deadline_ms: u64,
    last_ms: u64,
    freq: u32,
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
        let (last_ms, freq) = h.mem.access_get(db, &key);
        cands.push(KeyUsage {
            db,
            key,
            bytes,
            has_ttl: deadline.is_some(),
            deadline_ms: deadline.unwrap_or(0),
            last_ms,
            freq,
        });
    }
    (total, cands)
}

/// 选择牺牲者（BATCH-126：LRU/LFU 读 AccessStats 真实统计）。
///
/// - `*-lru`：`last_ms` 最小（最久未访问；无统计=0 ⇒ 最先出局）；
/// - `*-lfu`：`freq` 最小（最少访问；无统计=0 ⇒ 最先出局），平局按 `last_ms` 更旧者优先；
/// - `*-random`：任意（HashMap 迭代序，语义即随机）；
/// - `volatile-ttl`：deadline 最近；
/// - volatile-*：只在带 TTL 的候选里选，无 TTL 候选 ⇒ None（调用方回 OOM）。
fn select_victim(cands: &mut Vec<KeyUsage>, policy: MaxmemoryPolicy) -> Option<KeyUsage> {
    use MaxmemoryPolicy as P;
    let i = match policy {
        P::Noeviction => return None,
        P::VolatileTtl => cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.has_ttl)
            .min_by_key(|(_, c)| c.deadline_ms)
            .map(|(i, _)| i)?,
        P::AllkeysLru => cands
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| c.last_ms)
            .map(|(i, _)| i)?,
        P::VolatileLru => cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.has_ttl)
            .min_by_key(|(_, c)| c.last_ms)
            .map(|(i, _)| i)?,
        P::AllkeysLfu => cands
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| (c.freq, c.last_ms))
            .map(|(i, _)| i)?,
        P::VolatileLfu => cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.has_ttl)
            .min_by_key(|(_, c)| (c.freq, c.last_ms))
            .map(|(i, _)| i)?,
        P::VolatileRandom => cands
            .iter()
            .enumerate()
            .find(|(_, c)| c.has_ttl)
            .map(|(i, _)| i)?,
        P::AllkeysRandom => {
            if cands.is_empty() {
                return None;
            }
            0
        }
    };
    Some(cands.swap_remove(i))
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
        h.mem.access_remove(victim.db, &victim.key);
        actual = actual.saturating_sub(victim.bytes);
        evicted += 1;
    }
    // 统计表剪枝（BATCH-126）：候选集即全量存活 key，统计里的幽灵条目
    //（历史 DEL/过期残留）一并摘除——防统计表随历史键无限增长。淘汰路径
    // 本就是全量精算，此处 O(keys) 边际成本可忽略。
    {
        let live: std::collections::HashSet<(u8, Vec<u8>)> =
            cands.iter().map(|c| (c.db, c.key.clone())).collect();
        h.mem.access.retain_live(&live);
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

    // —— BATCH-126：LRU/LFU 真实统计选择器 ——

    fn usage(key: &str, last_ms: u64, freq: u32, has_ttl: bool) -> KeyUsage {
        KeyUsage {
            db: 0,
            key: key.as_bytes().to_vec(),
            bytes: 100,
            has_ttl,
            deadline_ms: if has_ttl { 10_000 } else { 0 },
            last_ms,
            freq,
        }
    }

    fn victim_key(mut cands: Vec<KeyUsage>, policy: MaxmemoryPolicy) -> Option<String> {
        select_victim(&mut cands, policy)
            .map(|v| String::from_utf8_lossy(&v.key).into_owned())
    }

    #[test]
    fn lru_picks_least_recently_touched() {
        let cands = vec![
            usage("a", 300, 1, false),
            usage("b", 100, 9, false), // 最久未访问（freq 高也不救）
            usage("c", 200, 5, false),
        ];
        assert_eq!(
            victim_key(cands.clone(), MaxmemoryPolicy::AllkeysLru).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn lfu_picks_least_frequent() {
        let cands = vec![
            usage("a", 300, 5, false),
            usage("b", 100, 1, false), // 最少访问（最近被访问也不救）
            usage("c", 200, 3, false),
        ];
        assert_eq!(
            victim_key(cands, MaxmemoryPolicy::AllkeysLfu).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn untouched_key_is_coldest_for_both() {
        // 无统计记录（历史键）按 (last_ms=0, freq=0) 最冷处理。
        let cands = vec![
            usage("hot", 999, 42, false),
            usage("ghost", 0, 0, false),
        ];
        assert_eq!(
            victim_key(cands.clone(), MaxmemoryPolicy::AllkeysLru).as_deref(),
            Some("ghost")
        );
        assert_eq!(
            victim_key(cands, MaxmemoryPolicy::AllkeysLfu).as_deref(),
            Some("ghost")
        );
    }

    #[test]
    fn volatile_lru_only_considers_ttl_keys() {
        // 无 TTL 的 key（哪怕最冷）不得被 volatile-lru 选中。
        let cands = vec![
            usage("no_ttl_cold", 0, 0, false),
            usage("ttl_warm", 500, 2, true),
            usage("ttl_cold", 100, 1, true),
        ];
        assert_eq!(
            victim_key(cands, MaxmemoryPolicy::VolatileLru).as_deref(),
            Some("ttl_cold")
        );
    }

    #[test]
    fn volatile_lfu_without_ttl_candidates_returns_none() {
        let cands = vec![usage("a", 100, 1, false), usage("b", 200, 2, false)];
        assert!(select_victim(&mut cands.clone(), MaxmemoryPolicy::VolatileLfu).is_none());
        // 对应的 allkeys-lfu 仍可淘汰（策略差异边界）。
        assert!(select_victim(&mut cands.clone(), MaxmemoryPolicy::AllkeysLfu).is_some());
    }

    #[test]
    fn volatile_ttl_still_prefers_nearest_deadline() {
        let mut a = usage("a", 0, 0, true);
        a.deadline_ms = 5_000;
        let mut b = usage("b", 999, 9, true);
        b.deadline_ms = 1_000;
        let cands = vec![a, b];
        assert_eq!(
            victim_key(cands, MaxmemoryPolicy::VolatileTtl).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn random_policies_still_work() {
        let cands = vec![usage("a", 1, 1, false), usage("b", 2, 2, false)];
        assert!(select_victim(&mut cands.clone(), MaxmemoryPolicy::AllkeysRandom).is_some());
        assert!(select_victim(&mut cands.clone(), MaxmemoryPolicy::Noeviction).is_none());
    }

    // —— BATCH-126：访问埋点命令分类 ——

    fn keys_of(name: &str, args: &[&str]) -> Vec<String> {
        let rest: Vec<Vec<u8>> = args.iter().map(|a| a.as_bytes().to_vec()).collect();
        touched_keys(name, &rest)
            .into_iter()
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect()
    }

    #[test]
    fn touched_keys_classification() {
        // 单 key（首参数）
        assert_eq!(keys_of("get", &["k"]), vec!["k"]);
        assert_eq!(keys_of("expire", &["k", "10"]), vec!["k"]);
        assert_eq!(keys_of("hset", &["k", "f", "v"]), vec!["k"]);
        // 多 key
        assert_eq!(keys_of("del", &["a", "b", "c"]), vec!["a", "b", "c"]);
        assert_eq!(keys_of("mget", &["a", "b"]), vec!["a", "b"]);
        // 键值交替（MSET 偶数下标）
        assert_eq!(keys_of("mset", &["a", "1", "b", "2"]), vec!["a", "b"]);
        assert_eq!(keys_of("msetnx", &["a", "1"]), vec!["a"]);
        // 源/目标双 key
        assert_eq!(keys_of("rename", &["src", "dst"]), vec!["src", "dst"]);
        assert_eq!(keys_of("copy", &["src", "dst"]), vec!["src", "dst"]);
        // 无 key 命令
        assert!(keys_of("ping", &[]).is_empty());
        assert!(keys_of("keys", &["*"]).is_empty());
        assert!(keys_of("info", &[]).is_empty());
        assert!(keys_of("multi", &[]).is_empty());
        assert!(keys_of("watch", &["k"]).is_empty());
        // 空参数（arity 错误命令）：不 panic、不记账
        assert!(keys_of("get", &[]).is_empty());
    }

    #[test]
    fn access_stats_touch_get_remove_and_clear() {
        let st = AccessStats::default();
        st.touch(0, b"a");
        let (last, freq) = st.get(0, b"a");
        assert!(last > 0 && freq == 1);
        st.touch(0, b"a");
        assert_eq!(st.get(0, b"a").1, 2);
        // db 隔离：db1 的同名 key 互不影响
        assert_eq!(st.get(1, b"a"), (0, 0));
        st.remove(0, b"a");
        assert_eq!(st.get(0, b"a"), (0, 0));
        st.touch(0, b"a");
        st.touch(1, b"b");
        st.clear_db(0);
        assert_eq!(st.get(0, b"a"), (0, 0));
        assert_eq!(st.get(1, b"b").1, 1);
        st.clear();
        assert_eq!(st.len(), 0);
    }

    #[test]
    fn access_stats_retain_live_prunes_ghosts() {
        let st = AccessStats::default();
        st.touch(0, b"live");
        st.touch(0, b"ghost");
        st.touch(1, b"live1");
        let mut live = std::collections::HashSet::new();
        live.insert((0u8, b"live".to_vec()));
        live.insert((1u8, b"live1".to_vec()));
        st.retain_live(&live);
        assert_eq!(st.len(), 2);
        assert_eq!(st.get(0, b"ghost"), (0, 0));
        assert_eq!(st.get(0, b"live").1, 1);
    }
}
