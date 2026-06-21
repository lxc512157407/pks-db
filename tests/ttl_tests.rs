//! Plan 9 测试迁移：storage::ttl 集成测试（迁移自 src/storage/ttl.rs）。
//!
//! 验证 TTL 注册表的核心契约：注册后存活、零 TTL 不注册、
//! 移除后失活、多 key 隔离、未注册 key 不被误判过期。
//!
//! 注意：底层使用进程级全局 EXPIRY_MAP，测试间共享状态，
//! 因此每个测试使用独立的表名/键空间以避免污染。

use pks_db::storage::ttl;

/// 注册正 TTL 后，is_alive / has_ttl 应为 true，is_expired 应为 false。
#[test]
fn ttl_register_makes_key_alive_and_not_expired() {
    // Arrange — 使用本测试专属表名
    let table = "test_register_and_alive";

    // Act
    ttl::register(table, 1, 60);

    // Assert
    assert!(ttl::is_alive(table, 1));
    assert!(ttl::has_ttl(table, 1));
    assert!(!ttl::is_expired(table, 1));
}

/// 未注册 TTL 的 key 既不算 alive，也不算过期（三态一致）。
#[test]
fn ttl_unregistered_key_is_not_alive_nor_expired() {
    // Arrange — 与其他测试不冲突的表名/键
    let table = "no_ttl_table";

    // Act & Assert — 无需 Act
    assert!(!ttl::is_alive(table, 999));
    assert!(!ttl::has_ttl(table, 999));
    assert!(!ttl::is_expired(table, 999)); // 无 TTL → 非过期
}

/// remove 后，key 应立即失活且不再被记为已注册。
#[test]
fn ttl_remove_deactivates_key() {
    // Arrange
    let table = "remove_test";
    ttl::register(table, 1, 60);
    assert!(ttl::is_alive(table, 1));

    // Act
    ttl::remove(table, 1);

    // Assert
    assert!(!ttl::is_alive(table, 1));
    assert!(!ttl::has_ttl(table, 1));
}

/// ttl_secs == 0 视为"不过期"，不应在注册表中留下记录。
#[test]
fn ttl_zero_ttl_does_not_register() {
    // Arrange
    let table = "zero_test";

    // Act
    ttl::register(table, 1, 0);

    // Assert
    assert!(!ttl::is_alive(table, 1));
    assert!(!ttl::has_ttl(table, 1));
}

/// 同一表内多个 key 应彼此独立：注册 1 和 2，不影响对 3 的判定。
#[test]
fn ttl_keys_within_same_table_are_isolated() {
    // Arrange
    let table = "multi_test";
    ttl::register(table, 1, 60);
    ttl::register(table, 2, 60);

    // Act & Assert — 已注册的存活，未注册的不存活
    assert!(ttl::is_alive(table, 1));
    assert!(ttl::is_alive(table, 2));
    assert!(!ttl::is_alive(table, 3));
    assert!(!ttl::has_ttl(table, 3));
}
