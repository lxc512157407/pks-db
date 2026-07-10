//! TTL Bridge - 已废弃（S-3 重构：移除全局状态）
//!
//! S-3 修复：此模块已废弃，TTL功能现在通过实例级 TtlManager 提供。
//! 所有调用者应持有 TtlManager 实例并直接调用实例方法。

/// 注册 TTL（已废弃 - 使用 TtlManager::register）
#[deprecated(note = "使用 TtlManager::register 实例方法代替")]
pub fn register_ttl(_table: &str, _key: i64, _ttl_secs: u64) {
    panic!("TTL Bridge 已废弃：使用 TtlManager::register 实例方法代替");
}

/// 检查是否存在 TTL（已废弃 - 使用 TtlManager::has_ttl）
#[deprecated(note = "使用 TtlManager::has_ttl 实例方法代替")]
pub fn has_ttl(_table: &str, _key: i64) -> bool {
    panic!("TTL Bridge 已废弃：使用 TtlManager::has_ttl 实例方法代替");
}

/// 检查是否已过期（已废弃 - 使用 TtlManager::is_expired）
#[deprecated(note = "使用 TtlManager::is_expired 实例方法代替")]
pub fn is_expired(_table: &str, _key: i64) -> bool {
    panic!("TTL Bridge 已废弃：使用 TtlManager::is_expired 实例方法代替");
}
