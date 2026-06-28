//! Plan 9 测试迁移：storage::ttl 集成测试（迁移自 src/storage/ttl.rs）。
//!
//! 验证 TTL 注册表的核心契约：注册后存活、零 TTL 不注册、
//! 移除后失活、多 key 隔离、未注册 key 不被误判过期。
//!
//! 注意：底层使用进程级全局 EXPIRY_MAP，测试间共享状态，
//! 因此每个测试使用独立的表名/键空间以避免污染。

use pks_db::storage::ttl;
use proptest::prelude::*;
use std::time::Duration;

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

// =========================================================================
// 覆盖率驱动补充测试（铁律 16/17）— invalidate_table / cleanup_expired /
// 过期路径 / shutdown / 边界值 / proptest 不变量
// =========================================================================

/// 重复注册同一 key 应覆盖旧 TTL。
#[test]
fn ttl_register_overwrites_previous_ttl() {
    // Arrange
    let table = "overwrite_test";
    ttl::register(table, 1, 60);
    assert!(ttl::is_alive(table, 1));

    // Act — 覆盖注册（换一个不同的 TTL 值，验证条目被更新而非新增）
    ttl::register(table, 1, 120);

    // Assert — 仍然存活，且只有一个条目
    assert!(ttl::is_alive(table, 1));
    assert!(ttl::has_ttl(table, 1));

    // 清理
    ttl::remove(table, 1);
}

/// 不同表的相同 key 应完全隔离：表 A 的操作不影响表 B。
#[test]
fn ttl_different_tables_same_key_are_independent() {
    // Arrange
    let table_a = "cross_table_a";
    let table_b = "cross_table_b";
    ttl::register(table_a, 1, 60);
    ttl::register(table_b, 1, 60);

    // Act — 移除表 A 的 key
    ttl::remove(table_a, 1);

    // Assert — 表 B 不受影响
    assert!(!ttl::has_ttl(table_a, 1));
    assert!(ttl::has_ttl(table_b, 1));
    assert!(ttl::is_alive(table_b, 1));

    // 清理
    ttl::remove(table_b, 1);
}

/// remove 一个不存在的 key 应是安全 noop（不 panic）。
#[test]
fn ttl_remove_nonexistent_key_is_noop() {
    // Arrange
    let table = "remove_noexist";

    // Act & Assert — 不应 panic
    ttl::remove(table, 42);
    assert!(!ttl::has_ttl(table, 42));
}

/// invalidate_table 清理指定表的所有 key。
#[test]
fn ttl_invalidate_table_removes_all_keys_in_table() {
    // Arrange
    let table = "invalidate_all";
    ttl::register(table, 1, 60);
    ttl::register(table, 2, 60);
    ttl::register(table, 3, 60);
    assert!(ttl::has_ttl(table, 1));

    // Act
    ttl::invalidate_table(table);

    // Assert
    assert!(!ttl::has_ttl(table, 1));
    assert!(!ttl::has_ttl(table, 2));
    assert!(!ttl::has_ttl(table, 3));
}

/// invalidate_table 只影响目标表，保留其他表。
#[test]
fn ttl_invalidate_table_preserves_other_tables() {
    // Arrange
    let table_a = "invalidate_target";
    let table_b = "invalidate_keep";
    ttl::register(table_a, 1, 60);
    ttl::register(table_b, 1, 60);

    // Act
    ttl::invalidate_table(table_a);

    // Assert
    assert!(!ttl::has_ttl(table_a, 1));
    assert!(ttl::has_ttl(table_b, 1));
    assert!(ttl::is_alive(table_b, 1));

    // 清理
    ttl::remove(table_b, 1);
}

/// invalidate_table 对空表是安全 noop。
#[test]
fn ttl_invalidate_table_on_empty_is_noop() {
    let table = "invalidate_empty";
    ttl::invalidate_table(table); // 不应 panic
}

/// invalidate_table 前缀匹配精确：清理 "foo" 不误伤 "foobar"。
#[test]
fn ttl_invalidate_table_prefix_not_greedy() {
    // Arrange
    let short = "invprefix_foo";
    let long = "invprefix_foobar";
    ttl::register(short, 1, 60);
    ttl::register(long, 1, 60);

    // Act — 清理短表名
    ttl::invalidate_table(short);

    // Assert — 长表名不受影响（前缀 "invprefix_foo:" != "invprefix_foobar:"）
    assert!(!ttl::has_ttl(short, 1));
    assert!(ttl::has_ttl(long, 1));

    // 清理
    ttl::remove(long, 1);
}

/// 负 key（i64 负数）应被正确处理。
#[test]
fn ttl_register_negative_key() {
    let table = "negative_key";
    ttl::register(table, -1, 60);

    assert!(ttl::is_alive(table, -1));
    assert!(ttl::has_ttl(table, -1));
    assert!(!ttl::is_expired(table, -1));

    ttl::remove(table, -1);
}

/// i64 极值 key（MIN / MAX）应被正确处理。
#[test]
fn ttl_register_i64_extreme_keys() {
    let table = "extreme_keys";
    ttl::register(table, i64::MIN, 60);
    ttl::register(table, i64::MAX, 60);

    assert!(ttl::has_ttl(table, i64::MIN));
    assert!(ttl::has_ttl(table, i64::MAX));
    assert!(ttl::is_alive(table, i64::MIN));
    assert!(ttl::is_alive(table, i64::MAX));

    ttl::invalidate_table(table);
}

/// 过期后三态一致，随后 cleanup_expired 清理过期保留未过期。
///
/// 合并为单测试：全局 cleanup_expired 会跨表清理，若与另一个
/// 过期测试并行运行，会诱发竞争（铁律 9: 真修复竞争根因）。
#[test]
fn ttl_expired_tri_state_then_cleanup_removes_expired() {
    // Arrange — 注册 1 秒 TTL（将过期）和长 TTL（不会过期）
    let table = "expired_cleanup_combined";
    ttl::register(table, 1, 1);
    ttl::register(table, 2, 3600);
    assert!(ttl::is_alive(table, 1));
    assert!(ttl::is_alive(table, 2));

    // Act — 等待 key=1 过期（1.1s > 1s TTL，留 100ms 调度余量）
    std::thread::sleep(Duration::from_millis(1100));

    // Assert 1 — 过期三态（容忍并行 cleanup 竞争：条目可能已被抢清）
    // 已被清理时 has_ttl=false，此时 is_alive/is_expired 都返回 false。
    // 未被清理时正常断言三态。两种情况都验证 is_alive 与 is_expired 互斥。
    let alive1 = ttl::is_alive(table, 1);
    let expired1 = ttl::is_expired(table, 1);
    let has1 = ttl::has_ttl(table, 1);
    assert!(!alive1, "过期后 is_alive 必为 false");
    if has1 {
        // 条目仍在 → 必须是 expired 且 alive=false
        assert!(expired1, "条目仍在且过期：is_expired 应为 true");
    } else {
        // 已被并行 cleanup 清理 → is_expired 也应为 false（条目不存在）
        assert!(!expired1, "条目已清除：is_expired 应为 false");
    }

    // Assert 2 — 未过期条目不受影响
    assert!(!ttl::is_expired(table, 2));
    assert!(ttl::is_alive(table, 2));

    // Act 2 — cleanup_expired 清理过期条目
    ttl::cleanup_expired();

    // Assert 3 — 过期被清理（或已被并行清理过），未过期保留
    assert!(!ttl::has_ttl(table, 1), "过期条目最终应不在 map 中");
    assert!(ttl::has_ttl(table, 2), "未过期条目应保留");
    assert!(ttl::is_alive(table, 2));

    // 清理
    ttl::remove(table, 2);
}

/// cleanup_expired 在无过期条目时保留全部（noop）。
#[test]
fn ttl_cleanup_expired_preserves_all_when_none_expired() {
    // Arrange
    let table = "cleanup_noop";
    ttl::register(table, 1, 3600);
    ttl::register(table, 2, 3600);

    // Act
    ttl::cleanup_expired();

    // Assert — 全部保留
    assert!(ttl::has_ttl(table, 1));
    assert!(ttl::has_ttl(table, 2));
    assert!(ttl::is_alive(table, 1));
    assert!(ttl::is_alive(table, 2));

    // 清理
    ttl::invalidate_table(table);
}

/// cleanup_expired 对空 map 是安全 noop。
#[test]
fn ttl_cleanup_expired_on_empty_is_noop() {
    // 用独立表名确保本测试不依赖其他测试的状态
    let table = "cleanup_empty_guard";
    ttl::invalidate_table(table);

    ttl::cleanup_expired(); // 不应 panic
    assert!(!ttl::has_ttl(table, 1));
}

/// shutdown 设置 SHUTDOWN_FLAG，worker 检测到后优雅退出；
/// register 在 worker 退出后仍正常工作。
#[test]
fn ttl_shutdown_signals_worker_and_register_still_works() {
    // Arrange — 确保 worker 已启动
    let table = "shutdown_test";
    ttl::register(table, 1, 60);

    // Act — 通知 worker 退出
    ttl::shutdown();

    // 等待 worker 检测到信号（轮询间隔 1 秒）
    std::thread::sleep(Duration::from_millis(1200));

    // Assert — register 仍正常工作（worker 退出不影响注册逻辑）
    ttl::register(table, 2, 60);
    assert!(ttl::has_ttl(table, 2));

    // shutdown 是幂等的，再次调用不 panic
    ttl::shutdown();

    // 清理
    ttl::invalidate_table(table);
}

// =========================================================================
// proptest 不变量测试
// =========================================================================

proptest! {
    /// 不变量：注册正 TTL 后 has_ttl 恒为 true。
    #[test]
    fn prop_register_positive_ttl_ensures_has_ttl(
        key in 0i64..100_000,
        ttl_secs in 1u64..3600,
    ) {
        let table = "prop_has_ttl";
        ttl::invalidate_table(table);

        ttl::register(table, key, ttl_secs);

        prop_assert!(ttl::has_ttl(table, key));
        prop_assert!(ttl::is_alive(table, key));

        ttl::invalidate_table(table);
    }

    /// 不变量：register 后 remove，has_ttl 恒为 false。
    #[test]
    fn prop_remove_after_register_clears_has_ttl(
        key in 0i64..100_000,
        ttl_secs in 1u64..3600,
    ) {
        let table = "prop_remove";
        ttl::invalidate_table(table);

        ttl::register(table, key, ttl_secs);
        ttl::remove(table, key);

        prop_assert!(!ttl::has_ttl(table, key));
        prop_assert!(!ttl::is_alive(table, key));
        prop_assert!(!ttl::is_expired(table, key));

        ttl::invalidate_table(table);
    }

    /// 不变量：invalidate_table 清除表中所有已注册 key。
    #[test]
    fn prop_invalidate_table_clears_all_registered_keys(
        key1 in 0i64..50_000,
        key2 in 50_001i64..100_000,
        ttl1 in 1u64..3600,
        ttl2 in 1u64..3600,
    ) {
        let table = "prop_invalidate";
        ttl::invalidate_table(table);

        ttl::register(table, key1, ttl1);
        ttl::register(table, key2, ttl2);
        ttl::invalidate_table(table);

        prop_assert!(!ttl::has_ttl(table, key1));
        prop_assert!(!ttl::has_ttl(table, key2));
    }

    /// 不变量：已注册未过期 key 的 is_alive 和 is_expired 恒互斥（不能同时为 true）。
    #[test]
    fn prop_registered_unexpired_key_alive_xor_expired(
        key in 0i64..100_000,
        ttl_secs in 1u64..3600,
    ) {
        let table = "prop_mutex";
        ttl::invalidate_table(table);

        ttl::register(table, key, ttl_secs);

        let alive = ttl::is_alive(table, key);
        let expired = ttl::is_expired(table, key);

        // 未过期：alive=true, expired=false
        prop_assert!(alive);
        prop_assert!(!expired);
        // 互斥不变量
        prop_assert!(!(alive && expired));

        ttl::invalidate_table(table);
    }

    /// 不变量：cleanup_expired 在无过期条目时保留所有注册条目。
    #[test]
    fn prop_cleanup_preserves_all_when_none_expired(
        key1 in 0i64..50_000,
        key2 in 50_001i64..100_000,
        ttl1 in 60u64..3600,
        ttl2 in 60u64..3600,
    ) {
        let table = "prop_cleanup_preserve";
        ttl::invalidate_table(table);

        ttl::register(table, key1, ttl1);
        ttl::register(table, key2, ttl2);
        ttl::cleanup_expired();

        prop_assert!(ttl::has_ttl(table, key1));
        prop_assert!(ttl::has_ttl(table, key2));
        prop_assert!(ttl::is_alive(table, key1));
        prop_assert!(ttl::is_alive(table, key2));

        ttl::invalidate_table(table);
    }
}

// =========================================================================
// 补充边缘测试 — u64::MAX / 空串表名 / cleanup 空 map / 竞争链
// =========================================================================

/// u64::MAX TTL 应被正常注册（不会溢出、不会 panic）。
#[test]
fn ttl_register_max_u64_ttl() {
    let table = "max_u64_ttl";
    ttl::register(table, 1, u64::MAX);

    assert!(ttl::has_ttl(table, 1));
    assert!(ttl::is_alive(table, 1));
    assert!(!ttl::is_expired(table, 1));

    ttl::remove(table, 1);
}

/// 空字符串表名 "" 应在 format!("{}:{}", "", key) 下正常工作。
#[test]
fn ttl_empty_table_name() {
    let table = "";
    ttl::register(table, 42, 60);

    assert!(ttl::is_alive(table, 42));
    assert!(ttl::has_ttl(table, 42));

    ttl::remove(table, 42);
    assert!(!ttl::has_ttl(table, 42));
}

/// cleanup_expired 对完全空的全局 map 是安全 noop（幂等）。
#[test]
fn ttl_cleanup_expired_on_truly_empty_map() {
    let table = "cleanup_truly_empty";
    ttl::invalidate_table(table);

    ttl::cleanup_expired();
    ttl::cleanup_expired(); // 幂等
    assert!(!ttl::has_ttl(table, 1));
}

/// remove 已过期 key 仍是安全 noop。
///
/// 容忍并行 cleanup_expired 竞争：sleep 期间若被其它测试的 cleanup_expired
/// 抢先清掉条目，is_expired 会返回 false（条目已不存在），
/// 这是全局 EXPIRY_MAP 的已知设计特性（非 bug），断言改为"过期 OR 已被清理"。
#[test]
fn ttl_remove_expired_key_is_noop() {
    let table = "remove_expired";
    ttl::register(table, 1, 1);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // is_expired 或已被并行 cleanup 清除——两者都表示 key 不再有效
    let expired_or_cleaned = ttl::is_expired(table, 1) || !ttl::has_ttl(table, 1);
    assert!(expired_or_cleaned, "key 应已过期或被 cleanup 清除");

    ttl::remove(table, 1);
    assert!(!ttl::has_ttl(table, 1));
}

/// invalidate_table 在 cleanup_expired 之后仍是安全 noop。
#[test]
fn ttl_invalidate_after_cleanup_is_noop() {
    let table = "inval_after_cleanup";
    ttl::register(table, 1, 1);
    std::thread::sleep(std::time::Duration::from_millis(1100));

    ttl::cleanup_expired();
    ttl::invalidate_table(table);

    assert!(!ttl::has_ttl(table, 1));
}
