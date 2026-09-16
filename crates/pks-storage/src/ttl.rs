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
        // 注：🔴-18.117 曾在此/读路径做过期条目的惰性清理（cleanup_expired），
        // 但清理只删注册条目不删数据行——条目被清后 has_ttl=false，过期行
        // 反而复活为永久可见（正确性破坏）。读路径因此全部纯化；
        // 注册表内存由 TTL 行的真实删除路径（update/delete/remove）收敛，
        // 独立的过期数据清扫（连行删除）留待后续 reaper。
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

    /// 检查 key 是否有有效的 TTL（已注册且未过期）——纯读，无副作用
    pub fn is_alive(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => match map.get(&cache_key) {
                Some(expiry) => Instant::now() < *expiry,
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

    /// 表上是否存在任何 TTL 注册（结果缓存 put 侧据此跳过——缓存失效
    /// 只挂在写路径，TTL 过期不触发失效，缓存 TTL 行会在过期后回放）
    pub fn has_table_ttl(&self, table: &str) -> bool {
        let prefix = format!("{}:", table);
        self.read_map()
            .is_some_and(|map| map.keys().any(|k| k.starts_with(&prefix)))
    }

    /// 检查数据是否已过期（注册了 TTL 且已过期）——纯读，无副作用
    pub fn is_expired(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => match map.get(&cache_key) {
                Some(expiry) => Instant::now() >= *expiry,
                None => false, // 没有注册 TTL → 不算过期
            },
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

#[cfg(test)]
mod ttl_tests {
    use super::*;

    #[test]
    fn register_zero_ttl_skips() {
        let m = TtlManager::new();
        m.register("t", 1, 0);
        assert!(!m.has_ttl("t", 1), "ttl=0 不注册");
        assert!(m.is_empty());
    }

    #[test]
    fn register_overflow_fallback_to_100_years() {
        let m = TtlManager::new();
        // u64::MAX 秒会溢出，fallback 到 100 年
        m.register("t", 1, u64::MAX);
        assert!(m.has_ttl("t", 1));
        assert!(!m.is_expired("t", 1), "100 年不会过期");
    }

    #[test]
    fn is_alive_three_states() {
        let m = TtlManager::new();
        // 未注册
        assert!(!m.is_alive("t", 1));
        // 注册 1 秒后仍存活
        m.register("t", 2, 1);
        assert!(m.is_alive("t", 2));
        // 等待 2 秒（超过 1 秒 TTL）后应过期
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert!(!m.is_alive("t", 2), "TTL 过期后不再 alive");
    }

    #[test]
    fn is_expired_complement_of_is_alive() {
        let m = TtlManager::new();
        m.register("t", 1, 1);
        assert!(!m.is_expired("t", 1));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert!(m.is_expired("t", 1));
        // 未注册的 key 不算过期
        assert!(!m.is_expired("t", 999));
    }

    #[test]
    fn has_table_ttl() {
        let m = TtlManager::new();
        assert!(!m.has_table_ttl("t"));
        m.register("t", 1, 10);
        assert!(m.has_table_ttl("t"));
        m.invalidate_table("t");
        assert!(!m.has_table_ttl("t"));
    }

    #[test]
    fn remove_deletes_ttl() {
        let m = TtlManager::new();
        m.register("t", 1, 10);
        assert!(m.has_ttl("t", 1));
        m.remove("t", 1);
        assert!(!m.has_ttl("t", 1));
    }

    #[test]
    fn invalidate_table_clears_all() {
        let m = TtlManager::new();
        m.register("t", 1, 10);
        m.register("t", 2, 10);
        m.register("other", 1, 10);
        assert_eq!(m.len(), 3);
        m.invalidate_table("t");
        assert_eq!(m.len(), 1);
        assert!(m.has_ttl("other", 1));
    }

    #[test]
    fn cleanup_expired_removes_only_expired() {
        let m = TtlManager::new();
        m.register("t", 1, 1);  // 1 秒后过期
        m.register("t", 2, 100); // 不过期
        assert_eq!(m.len(), 2);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        m.cleanup_expired();
        assert_eq!(m.len(), 1);
        assert!(m.has_ttl("t", 2));
    }

    #[test]
    fn len_and_is_empty() {
        let m = TtlManager::new();
        assert!(m.is_empty());
        assert_eq!(m.len(), 0);
        m.register("t", 1, 10);
        assert!(!m.is_empty());
        assert_eq!(m.len(), 1);
    }
}
