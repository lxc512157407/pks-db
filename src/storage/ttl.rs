//! TTL 自动过期清理
//!
//! 基于 Instant 时间戳的 TTL 机制，注册每条数据的过期时间。
//! 查询时检查 key 是否已过期。
//!
//! 设计：
//!   - 写入时注册 TTL：`register(table, key, ttl_secs)`
//!   - 查询时检查：`is_expired(table, key)` → true 表示已过期
//!   - `is_alive(table, key)` → true 表示有 TTL 且未过期
//!
//! DSQP 用法：
//! ```json
//! {"operation": "insert", "table": "sessions", "data": {"token": "abc"}, "ttl": 3600}
//! ```

use std::collections::HashMap as StdMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// TTL 注册表 — key: "table:key", value: 过期时间点
pub struct TtlManager {
    expiry_map: RwLock<StdMap<String, Instant>>,
}

impl Default for TtlManager {
    fn default() -> Self {
        Self {
            expiry_map: RwLock::new(StdMap::new()),
        }
    }
}

impl TtlManager {
    /// 创建新的TTL管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 安全写锁辅助
    fn write_map(&self) -> Option<std::sync::RwLockWriteGuard<'_, StdMap<String, Instant>>> {
        self.expiry_map.write().ok()
    }

    /// 安全读锁辅助
    fn read_map(&self) -> Option<std::sync::RwLockReadGuard<'_, StdMap<String, Instant>>> {
        self.expiry_map.read().ok()
    }

    /// 注册TTL
    pub fn register(&self, table: &str, key: i64, ttl_secs: u64) {
        // 🔴-18.117 修复：原 ensure_cleanup_worker 启动的后台线程无法访问 self，
        // expiry_map 从不被清理。改为在 register 中 opportunistically 调用 cleanup_expired，
        // 每 100 次注册扫一次全表，平衡清理效果与写路径开销。
        use std::sync::atomic::AtomicUsize;
        static CLEANUP_COUNTER: AtomicUsize = AtomicUsize::new(0);
        if CLEANUP_COUNTER
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .is_multiple_of(100)
        {
            self.cleanup_expired();
        }
        if ttl_secs == 0 {
            return;
        }
        let cache_key = format!("{}:{}", table, key);
        // GATE-01 修复：超大 ttl_secs 会令 Instant + Duration 溢出 panic。
        // 语义：溢出 = 永不过期。回退用 100 年（绝对安全，所有平台 Instant 都装得下）。
        let now = Instant::now();
        let expiry = now
            .checked_add(Duration::from_secs(ttl_secs))
            .unwrap_or_else(|| now + Duration::from_secs(100 * 365 * 24 * 3600));
        if let Some(mut map) = self.write_map() {
            map.insert(cache_key, expiry);
        }
    }

    /// 检查 key 是否有有效的 TTL（已注册且未过期）
    pub fn is_alive(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => match map.get(&cache_key) {
                Some(expiry) => {
                    let alive = Instant::now() < *expiry;
                    if !alive {
                        // 🔴-18.117 修复：发现已过期条目时惰性清理
                        drop(map);
                        self.cleanup_expired();
                    }
                    alive
                }
                None => false,
            },
            _ => false,
        }
    }

    /// 检查 key 是否注册了 TTL（不管是否过期）
    pub fn has_ttl(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        self.read_map()
            .is_some_and(|map| map.contains_key(&cache_key))
    }

    /// 检查数据是否已过期（注册了 TTL 且已过期）
    pub fn is_expired(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => {
                let expired = match map.get(&cache_key) {
                    Some(expiry) => Instant::now() >= *expiry,
                    None => false, // 没有注册 TTL → 不算过期
                };
                // 🔴-18.117 修复：发现过期条目时惰性清理
                if expired {
                    drop(map);
                    self.cleanup_expired();
                }
                expired
            }
            _ => false,
        }
    }

    /// 移除 TTL 注册
    pub fn remove(&self, table: &str, key: i64) {
        let cache_key = format!("{}:{}", table, key);
        if let Some(mut map) = self.write_map() {
            map.remove(&cache_key);
        }
    }

    /// 使表的所有TTL过期
    pub fn invalidate_table(&self, table: &str) {
        let prefix = format!("{}:", table);
        if let Some(mut map) = self.write_map() {
            map.retain(|key, _| !key.starts_with(&prefix));
        }
    }

    /// 清理所有已过期的 TTL 条目（惰性清理，防止内存泄漏）
    pub fn cleanup_expired(&self) {
        let now = Instant::now();
        if let Some(mut map) = self.write_map() {
            map.retain(|_, expiry| now < *expiry);
        }
    }

    /// 获取当前注册的TTL数量（用于测试）
    #[doc(hidden)]
    pub fn len(&self) -> usize {
        self.read_map().map(|map| map.len()).unwrap_or(0)
    }

    /// 判断是否为空
    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// H67 修复：通知 cleanup worker 优雅退出
    ///
    /// 在进程关闭/数据库 close 时调用。
    /// 当前实现已移除后台 worker，此方法为 no-op 保留（API 兼容）。
    pub fn shutdown(&self) {
        // no-op: cleanup 已改为惰性触发，无需全局 shutdown 信号
    }
}
