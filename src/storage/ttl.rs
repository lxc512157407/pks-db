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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, RwLock};
use std::time::{Duration, Instant};
// STATIC_OK: 进程级单次初始化守护
static CLEANUP_WORKER: Once = Once::new();

/// H67 修复：cleanup worker 的停止信号
// STATIC_OK: 原子关闭标志
static SHUTDOWN_FLAG: std::sync::atomic::AtomicBool = AtomicBool::new(false);

/// TTL 注册表 — key: "table:key", value: 过期时间点
static EXPIRY_MAP: once_cell::sync::Lazy<RwLock<StdMap<String, Instant>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(StdMap::new()));

/// 安全写锁辅助
fn write_map() -> Option<std::sync::RwLockWriteGuard<'static, StdMap<String, Instant>>> {
    EXPIRY_MAP.write().ok()
}

/// 安全读锁辅助
fn read_map() -> Option<std::sync::RwLockReadGuard<'static, StdMap<String, Instant>>> {
    EXPIRY_MAP.read().ok()
}

/// 注册 TTL
pub fn register(table: &str, key: i64, ttl_secs: u64) {
    ensure_cleanup_worker();
    if ttl_secs == 0 {
        return;
    }
    let cache_key = format!("{}:{}", table, key);
    let expiry = Instant::now() + Duration::from_secs(ttl_secs);
    if let Some(mut map) = write_map() {
        map.insert(cache_key, expiry);
    }
}

/// 检查 key 是否有有效的 TTL（已注册且未过期）
pub fn is_alive(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    if let Some(map) = read_map() {
        match map.get(&cache_key) {
            Some(expiry) => Instant::now() < *expiry,
            None => false,
        }
    } else {
        false
    }
}

/// 检查 key 是否注册了 TTL（不管是否过期）
pub fn has_ttl(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    read_map().is_some_and(|map| map.contains_key(&cache_key))
}

/// 检查数据是否已过期（注册了 TTL 且已过期）
pub fn is_expired(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    if let Some(map) = read_map() {
        match map.get(&cache_key) {
            Some(expiry) => Instant::now() >= *expiry,
            None => false, // 没有注册 TTL → 不算过期
        }
    } else {
        false
    }
}

/// 移除 TTL 注册
pub fn remove(table: &str, key: i64) {
    let cache_key = format!("{}:{}", table, key);
    if let Some(mut map) = write_map() {
        map.remove(&cache_key);
    }
}

/// 清理指定表的所有 TTL
pub fn invalidate_table(table: &str) {
    let prefix = format!("{}:", table);
    if let Some(mut map) = write_map() {
        map.retain(|k, _| !k.starts_with(&prefix));
    }
}

/// 清理所有已过期的 TTL 条目（惰性清理，防止内存泄漏）
pub fn cleanup_expired() {
    let now = Instant::now();
    if let Some(mut map) = write_map() {
        map.retain(|_, expiry| now < *expiry);
    }
}

fn ensure_cleanup_worker() {
    CLEANUP_WORKER.call_once(|| {
        std::thread::spawn(|| loop {
            // H67 修复：用短间隔轮询检查 shutdown 信号，实现优雅关闭
            // 每 60 秒执行一次 cleanup，但每 1 秒检查一次 shutdown
            for _ in 0..60 {
                if SHUTDOWN_FLAG.load(Ordering::SeqCst) {
                    tracing::info!("TTL cleanup worker 正在优雅退出");
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            cleanup_expired();
        });
    });
}

/// H67 修复：通知 cleanup worker 优雅退出
///
/// 在进程关闭/数据库 close 时调用。
/// worker 会在最多 1 秒内检测到信号并退出。
pub fn shutdown() {
    SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_register_and_alive() {
        register("test_table", 1, 60);
        assert!(is_alive("test_table", 1));
        assert!(has_ttl("test_table", 1));
        assert!(!is_expired("test_table", 1));
    }

    #[test]
    fn test_no_ttl_not_alive() {
        assert!(!is_alive("no_ttl_table", 999));
        assert!(!has_ttl("no_ttl_table", 999));
        assert!(!is_expired("no_ttl_table", 999)); // No TTL → not expired
    }

    #[test]
    fn test_remove_ttl() {
        register("remove_test", 1, 60);
        assert!(is_alive("remove_test", 1));
        remove("remove_test", 1);
        assert!(!is_alive("remove_test", 1));
        assert!(!has_ttl("remove_test", 1));
    }

    #[test]
    fn test_zero_ttl_no_register() {
        register("zero_test", 1, 0);
        assert!(!is_alive("zero_test", 1));
        assert!(!has_ttl("zero_test", 1));
    }

    #[test]
    fn test_different_keys() {
        register("multi_test", 1, 60);
        register("multi_test", 2, 60);
        assert!(is_alive("multi_test", 1));
        assert!(is_alive("multi_test", 2));
        assert!(!is_alive("multi_test", 3));
        assert!(!has_ttl("multi_test", 3));
    }
}
