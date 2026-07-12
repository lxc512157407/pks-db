//! Plan 9 测试迁移：storage::ttl 集成测试（迁移自 src/storage/ttl.rs）。
//!
//! 验证 TTL 注册表的核心契约：注册后存活、零 TTL 不注册、
//! 移除后失活、多 key 隔离、未注册 key 不被误判过期。
//!
//! 注意：底层使用进程级全局 EXPIRY_MAP，测试间共享状态，
//! 因此每个测试使用独立的表名/键空间以避免污染。

use pks_db::storage::ttl::TtlManager;
use proptest::prelude::*;
use std::time::Duration;

/// 注册正 TTL 后，is_alive / has_ttl 应为 true，is_expired 应为 false。
#[test]
fn ttl_register_makes_key_alive_and_not_expired() {
    // Arrange — 使用本测试专属表名
    let table = "test_register_and_alive";
    let manager = TtlManager::new();

    // Act
    manager.register(table, 1, 60);

    // Assert
    assert!(manager.is_alive(table, 1));
    assert!(manager.has_ttl(table, 1));
    assert!(!manager.is_expired(table, 1));
}

/// 未注册 TTL 的 key 既不算 alive，也不算过期（三态一致）。
#[test]
fn ttl_unregistered_key_is_not_alive_nor_expired() {
    // Arrange — 与其他测试不冲突的表名/键
    let table = "no_ttl_table";
    let manager = TtlManager::new();

    // Act & Assert — 无需 Act
    assert!(!manager.is_alive(table, 999));
    assert!(!manager.has_ttl(table, 999));
    assert!(!manager.is_expired(table, 999)); // 无 TTL → 非过期
}

/// remove 后，key 应立即失活且不再被记为已注册。
#[test]
fn ttl_remove_deactivates_key() {
    // Arrange
    let table = "remove_test";
    let manager = TtlManager::new();
    manager.register(table, 1, 60);
    assert!(manager.is_alive(table, 1));

    // Act
    manager.remove(table, 1);

    // Assert
    assert!(!manager.is_alive(table, 1));
    assert!(!manager.has_ttl(table, 1));
    assert!(!manager.is_expired(table, 1));
}

/// remove 不存在的 key 是 no-op，不应 panic。
#[test]
fn ttl_remove_nonexistent_key_is_noop() {
    let manager = TtlManager::new();
    // Act & Assert — 不应 panic
    manager.remove("nonexistent_table", 999);
}

/// 同一表的多个 key 相互隔离。
#[test]
fn ttl_keys_within_same_table_are_isolated() {
    let table = "same_table_diff_keys";
    let manager = TtlManager::new();
    manager.register(table, 1, 60);
    manager.register(table, 2, 60);

    assert!(manager.is_alive(table, 1));
    assert!(manager.is_alive(table, 2));

    manager.remove(table, 1);

    assert!(!manager.is_alive(table, 1));
    assert!(manager.is_alive(table, 2));
}

/// 不同表的相同 key 互不干扰。
#[test]
fn ttl_different_tables_same_key_are_independent() {
    let manager = TtlManager::new();
    manager.register("table_a", 1, 60);
    manager.register("table_b", 1, 60);

    assert!(manager.is_alive("table_a", 1));
    assert!(manager.is_alive("table_b", 1));

    manager.remove("table_a", 1);

    assert!(!manager.is_alive("table_a", 1));
    assert!(manager.is_alive("table_b", 1));
}

/// 覆盖注册：同 key 再次 register 应更新 TTL。
#[test]
fn ttl_register_overwrites_previous_ttl() {
    let table = "overwrite_test";
    let manager = TtlManager::new();
    manager.register(table, 1, 3600); // 1 小时

    // Act — 覆盖为 1 秒
    manager.register(table, 1, 1);

    // Assert — 等 2 秒后应过期
    std::thread::sleep(Duration::from_millis(2000));
    assert!(!manager.is_alive(table, 1));
}

/// invalidate_table 移除指定表的所有 key。
#[test]
fn ttl_invalidate_table_removes_all_keys_in_table() {
    let table = "invalidate_test";
    let manager = TtlManager::new();
    manager.register(table, 1, 60);
    manager.register(table, 2, 60);
    manager.register(table, 3, 60);

    manager.invalidate_table(table);

    assert!(!manager.is_alive(table, 1));
    assert!(!manager.is_alive(table, 2));
    assert!(!manager.is_alive(table, 3));
}

/// invalidate_table 不影响其他表。
#[test]
fn ttl_invalidate_table_preserves_other_tables() {
    let manager = TtlManager::new();
    manager.register("table_a", 1, 60);
    manager.register("table_b", 1, 60);

    manager.invalidate_table("table_a");

    assert!(!manager.is_alive("table_a", 1));
    assert!(manager.is_alive("table_b", 1));
}

/// invalidate_table 前缀匹配不贪婪：不会误删 "test_backup"。
#[test]
fn ttl_invalidate_table_prefix_not_greedy() {
    let manager = TtlManager::new();
    manager.register("test", 1, 60);
    manager.register("test_backup", 1, 60);

    manager.invalidate_table("test");

    assert!(!manager.is_alive("test", 1));
    assert!(manager.is_alive("test_backup", 1));
}

/// invalidate_table 空表名不 panic。
#[test]
fn ttl_invalidate_table_on_empty_is_noop() {
    let manager = TtlManager::new();
    manager.register("some_table", 1, 60);
    manager.invalidate_table("");
    assert!(manager.is_alive("some_table", 1));
}

/// cleanup_expired 空表不 panic。
#[test]
fn ttl_cleanup_expired_on_empty_is_noop() {
    let manager = TtlManager::new();
    manager.cleanup_expired();
}

/// cleanup_expired 清理真正过期的条目。
#[test]
fn ttl_cleanup_expired_on_truly_empty_map() {
    let manager = TtlManager::new();
    manager.register("test", 1, 1);
    std::thread::sleep(Duration::from_millis(1200));
    manager.cleanup_expired();
    assert!(!manager.has_ttl("test", 1));
}

/// cleanup_expired 保留所有未过期条目。
#[test]
fn ttl_cleanup_expired_preserves_all_when_none_expired() {
    let table = "cleanup_none_expired";
    let manager = TtlManager::new();
    manager.register(table, 1, 3600);
    manager.register(table, 2, 3600);

    manager.cleanup_expired();

    assert!(manager.has_ttl(table, 1));
    assert!(manager.has_ttl(table, 2));
}

/// 零 TTL 不注册。
#[test]
fn ttl_zero_ttl_does_not_register() {
    let table = "zero_ttl";
    let manager = TtlManager::new();
    manager.register(table, 1, 0);

    assert!(!manager.has_ttl(table, 1));
}

/// 负 key 正常处理。
#[test]
fn ttl_register_negative_key() {
    let manager = TtlManager::new();
    manager.register("test", -999, 60);
    assert!(manager.is_alive("test", -999));
}

/// 空 table 名不 panic。
#[test]
fn ttl_empty_table_name() {
    let manager = TtlManager::new();
    manager.register("", 1, 60);
    assert!(manager.is_alive("", 1));
}

/// i64::MIN/MAX key 不 panic。
#[test]
fn ttl_register_i64_extreme_keys() {
    let manager = TtlManager::new();
    manager.register("test", i64::MIN, 60);
    manager.register("test", i64::MAX, 60);
    assert!(manager.is_alive("test", i64::MIN));
    assert!(manager.is_alive("test", i64::MAX));
}

/// 超大 u64::MAX TTL 不 panic，回退到 100 年。
#[test]
fn ttl_register_max_u64_ttl() {
    let manager = TtlManager::new();
    manager.register("test", 1, u64::MAX);
    assert!(manager.is_alive("test", 1));
}

/// cleanup_expired 后再 invalidate_table 不 panic。
#[test]
fn ttl_invalidate_after_cleanup_is_noop() {
    let table = "invalidate_after_cleanup";
    let manager = TtlManager::new();
    manager.register(table, 1, 1);
    std::thread::sleep(Duration::from_millis(1200));
    manager.cleanup_expired();
    manager.invalidate_table(table);
    assert!(!manager.has_ttl(table, 1));
}

/// 过期条目三态：has_ttl=true, is_alive=false, is_expired=true。
/// cleanup_expired 移除后：has_ttl=false, is_alive=false, is_expired=false。
#[test]
fn ttl_expired_tri_state_then_cleanup_removes_expired() {
    let table = "tri_state_test";
    let manager = TtlManager::new();
    manager.register(table, 1, 1);
    std::thread::sleep(Duration::from_millis(1200));

    // 过期后的三态
    assert!(manager.has_ttl(table, 1), "过期后仍 has_ttl");
    assert!(!manager.is_alive(table, 1), "过期后不 alive");
    assert!(manager.is_expired(table, 1), "过期后 is_expired");

    // cleanup 后的三态
    manager.cleanup_expired();
    assert!(!manager.has_ttl(table, 1), "cleanup 后不再 has_ttl");
    assert!(!manager.is_alive(table, 1), "cleanup 后仍不 alive");
    assert!(!manager.is_expired(table, 1), "cleanup 后不再 is_expired");
}

/// 移除过期条目是 no-op。
#[test]
fn ttl_remove_expired_key_is_noop() {
    let manager = TtlManager::new();
    manager.register("test", 1, 1);
    std::thread::sleep(Duration::from_millis(1200));
    manager.remove("test", 1);
    assert!(!manager.has_ttl("test", 1));
}

/// shutdown 通知 cleanup worker 退出，register 仍可工作。
#[test]
fn ttl_shutdown_signals_worker_and_register_still_works() {
    let manager = TtlManager::new();
    manager.shutdown();
    manager.register("test", 1, 60);
    assert!(manager.is_alive("test", 1));
}

// ══════════════════════════════════════════════════════════════
// proptest 不变量测试
// ══════════════════════════════════════════════════════════════

/// 注册正 TTL 后，has_ttl 应返回 true。
proptest! {
    #[test]
    fn prop_register_positive_ttl_ensures_has_ttl(
        ttl_secs in 1u64..1000
    ) {
        let manager = TtlManager::new();
        let table = "prop_test";
        manager.register(table, 1, ttl_secs);
        prop_assert!(manager.has_ttl(table, 1));
    }
}

/// 注册且未过期时，is_alive XOR is_expired（两者恰好一个为 true）。
proptest! {
    #[test]
    fn prop_registered_unexpired_key_alive_xor_expired(
        ttl_secs in 10u64..1000
    ) {
        let manager = TtlManager::new();
        let table = "prop_test";
        manager.register(table, 1, ttl_secs);
        let alive = manager.is_alive(table, 1);
        let expired = manager.is_expired(table, 1);
        prop_assert_eq!(alive, !expired);
    }
}

/// invalidate_table 清除表的所有已注册 key。
proptest! {
    #[test]
    fn prop_invalidate_table_clears_all_registered_keys(
        key1 in 1i64..1000i64,
        key2 in 1i64..1000i64
    ) {
        let manager = TtlManager::new();
        let table = "prop_test";
        manager.register(table, key1, 60);
        manager.register(table, key2, 60);

        manager.invalidate_table(table);

        prop_assert!(!manager.has_ttl(table, key1));
        prop_assert!(!manager.has_ttl(table, key2));
    }
}

/// remove 后 has_ttl 返回 false。
proptest! {
    #[test]
    fn prop_remove_after_register_clears_has_ttl(
        key in 1i64..1000i64
    ) {
        let manager = TtlManager::new();
        let table = "prop_test";
        manager.register(table, key, 60);
        manager.remove(table, key);

        prop_assert!(!manager.has_ttl(table, key));
    }
}

/// cleanup_expired 保留所有未过期条目。
proptest! {
    #[test]
    fn prop_cleanup_preserves_all_when_none_expired(
        ttl_secs in 100u64..10000
    ) {
        let manager = TtlManager::new();
        let table = "prop_test";
        manager.register(table, 1, ttl_secs);

        manager.cleanup_expired();

        prop_assert!(manager.has_ttl(table, 1));
    }
}
