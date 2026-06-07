/// TTL 自动过期清理
///
/// 基于 Instant 时间戳的 TTL 机制，注册每条数据的过期时间。
/// 查询时检查 key 是否已过期。
///
/// 设计：
///   - 写入时注册 TTL：`register(table, key, ttl_secs)`
///   - 查询时检查：`is_expired(table, key)` → true 表示已过期
///   - `is_alive(table, key)` → true 表示有 TTL 且未过期
///
/// DSQP 用法：
/// ```json
/// {"operation": "insert", "table": "sessions", "data": {"token": "abc"}, "ttl": 3600}
/// ```

use std::collections::HashMap as StdMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// TTL 注册表 — key: "table:key", value: 过期时间点
static EXPIRY_MAP: once_cell::sync::Lazy<RwLock<StdMap<String, Instant>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(StdMap::new()));

/// 注册 TTL
pub fn register(table: &str, key: i64, ttl_secs: u64) {
    if ttl_secs == 0 { return; }
    let cache_key = format!("{}:{}", table, key);
    let expiry = Instant::now() + Duration::from_secs(ttl_secs);
    EXPIRY_MAP.write().unwrap().insert(cache_key, expiry);
}

/// 检查 key 是否有有效的 TTL（已注册且未过期）
pub fn is_alive(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    let map = EXPIRY_MAP.read().unwrap();
    match map.get(&cache_key) {
        Some(expiry) => Instant::now() < *expiry,
        None => false,
    }
}

/// 检查 key 是否注册了 TTL（不管是否过期）
pub fn has_ttl(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    EXPIRY_MAP.read().unwrap().contains_key(&cache_key)
}

/// 检查数据是否已过期（注册了 TTL 且已过期）
pub fn is_expired(table: &str, key: i64) -> bool {
    let cache_key = format!("{}:{}", table, key);
    let map = EXPIRY_MAP.read().unwrap();
    match map.get(&cache_key) {
        Some(expiry) => Instant::now() >= *expiry,
        None => false, // 没有注册 TTL → 不算过期
    }
}

/// 移除 TTL 注册
pub fn remove(table: &str, key: i64) {
    let cache_key = format!("{}:{}", table, key);
    EXPIRY_MAP.write().unwrap().remove(&cache_key);
}

/// 清理指定表的所有 TTL
pub fn invalidate_table(table: &str) {
    let prefix = format!("{}:", table);
    EXPIRY_MAP.write().unwrap().retain(|k, _| !k.starts_with(&prefix));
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
