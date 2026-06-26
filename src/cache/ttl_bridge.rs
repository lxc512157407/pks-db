//! TTL Bridge - 委托到 storage::ttl 模块

/// 注册 TTL
pub fn register_ttl(table: &str, key: i64, ttl_secs: u64) {
    crate::storage::ttl::register(table, key, ttl_secs);
}

/// 检查是否存在 TTL
pub fn has_ttl(table: &str, key: i64) -> bool {
    crate::storage::ttl::has_ttl(table, key)
}

/// 检查是否已过期
pub fn is_expired(table: &str, key: i64) -> bool {
    crate::storage::ttl::is_expired(table, key)
}
