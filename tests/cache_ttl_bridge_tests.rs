//! cache::ttl_bridge 集成测试
//! 覆盖 cache/ttl_bridge.rs：register_ttl/has_ttl/is_expired 三个测试兼容 shim。
//! 注：ttl_bridge 委托一个静态 TtlManager，故用独立 table/key 避免与其他测试的全局静态冲突。

use pks_db::cache::{has_ttl, is_expired, register_ttl};

#[test]
fn register_ttl_then_has_ttl_true_and_not_expired() {
    // Arrange：独立 table/key 避免全局静态冲突
    let table = "__cache_ttl_bridge_register";

    // Act
    register_ttl(table, 424242, 3600);

    // Assert：已注册 + 未过期（TTL 3600s）
    assert!(has_ttl(table, 424242));
    assert!(!is_expired(table, 424242));
}

#[test]
fn unregistered_key_has_ttl_false_and_is_expired_does_not_panic() {
    // Arrange
    let table = "__cache_ttl_bridge_missing";

    // Act & Assert：未注册 → has_ttl=false；is_expired 不 panic
    assert!(!has_ttl(table, 999999));
    let _ = is_expired(table, 999999);
}
