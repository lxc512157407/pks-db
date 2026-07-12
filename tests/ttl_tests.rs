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

// ==================== 从 ttl_coverage_tests.rs 合并的测试 ====================

/// TTL Module Coverage Tests
///
/// **目的**：为 `src/storage/ttl.rs` 提升覆盖率
///
/// **覆盖内容**：
/// - register() 函数：TTL 注册的所有路径（正常、ttl_secs=0、溢出保护）
/// - is_alive() 函数：存活检查的所有路径
/// - is_expired() 函数：过期检查的所有路径
/// - has_ttl() 函数：TTL 存在性检查
/// - remove() 函数：TTL 移除操作
/// - cleanup worker：后台清理线程
/// - 并发安全性：多线程并发TTL操作
/// - 边界情况：极大TTL值、Instant溢出保护
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use pks_db::storage::ttl::TtlManager;

// 由于 TTL 模块使用全局静态变量，我们通过其公开API进行测试
// TTL 模块的函数：register, is_alive, is_expired, has_ttl, remove

#[cfg(test)]
mod ttl_registration_tests {
    use super::*;

    /// 测试正常 TTL 注册
    #[test]
    fn test_register_normal_ttl() {
        // Arrange
        let manager = TtlManager::new();
        let table = "test_table";
        let key = 123i64;
        let ttl_secs = 10u64;

        // Act
        manager.register(table, key, ttl_secs);

        // Assert - 验证 TTL 被正确注册
        assert!(manager.has_ttl(table, key));
        assert!(manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试 TTL 为 0 的情况（应该不注册）
    #[test]
    fn test_register_zero_ttl_does_not_register() {
        // Arrange
        let manager = TtlManager::new();
        let table = "test_table";
        let key = 456i64;
        let ttl_secs = 0u64;

        // Act
        manager.register(table, key, ttl_secs);

        // Assert - TTL 为 0 不应该注册
        assert!(!manager.has_ttl(table, key));
        assert!(!manager.is_alive(table, key));
    }

    /// 测试注册多个不同的 TTL
    #[test]
    fn test_register_multiple_different_ttls() {
        // Arrange
        let manager = TtlManager::new();
        let table = "multi_ttl_table";
        let keys = vec![1i64, 2, 3, 4, 5];
        let ttls = vec![1u64, 10, 60, 3600, 86400];

        // Act
        for (i, &key) in keys.iter().enumerate() {
            manager.register(table, key, ttls[i]);
        }

        // Assert
        for (i, &key) in keys.iter().enumerate() {
            assert!(manager.has_ttl(table, key),
                   "Key {} 应该有 TTL", key);
            assert!(manager.is_alive(table, key),
                   "Key {} 应该存活", key);
        }

        // Cleanup
        for &key in keys.iter() {
            manager.remove(table, key);
        }
    }

    /// 测试相同 key 重复注册 TTL（应该覆盖）
    #[test]
    fn test_register_same_key_multiple_times_overwrites() {
        // Arrange
        let manager = TtlManager::new();
        let table = "overwrite_table";
        let key = 789i64;

        // Act - 第一次注册
        manager.register(table, key, 10u64);
        let first_has_ttl = manager.has_ttl(table, key);

        // 第二次注册（不同的 TTL）
        manager.register(table, key, 20u64);
        let second_has_ttl = manager.has_ttl(table, key);

        // Assert - 两次都应该成功注册
        assert!(first_has_ttl);
        assert!(second_has_ttl);

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试不同表的相同 key 的 TTL
    #[test]
    fn test_register_same_key_different_tables() {
        // Arrange
        let manager = TtlManager::new();
        let tables = vec!["table_a", "table_b", "table_c"];
        let key = 999i64;

        // Act
        for table in &tables {
            manager.register(table, key, 30u64);
        }

        // Assert - 每个表的 key 都应该有独立的 TTL
        for table in &tables {
            assert!(manager.has_ttl(table, key),
                   "Table {} 的 key {} 应该有 TTL", table, key);
        }

        // Cleanup
        for table in &tables {
            manager.remove(table, key);
        }
    }

    /// 测试极短 TTL（1秒）
    #[test]
    fn test_register_very_short_ttl() {
        // Arrange
        let manager = TtlManager::new();
        let table = "short_ttl_table";
        let key = 111i64;
        let ttl_secs = 1u64;

        // Act
        manager.register(table, key, ttl_secs);

        // Assert - 刚注册时应该是活着的
        assert!(manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试中等 TTL（1小时）
    #[test]
    fn test_register_medium_ttl() {
        // Arrange
        let manager = TtlManager::new();
        let table = "medium_ttl_table";
        let key = 222i64;
        let ttl_secs = 3600u64; // 1 hour

        // Act
        manager.register(table, key, ttl_secs);

        // Assert
        assert!(manager.has_ttl(table, key));
        assert!(manager.is_alive(table, key));

        // Cleanup
        manager.remove(table, key);
    }
}

#[cfg(test)]
mod ttl_overflow_protection_tests {
    use super::*;

    /// 测试超大 TTL 值的溢出保护
    #[test]
    fn test_register_very_large_ttl_overflow_protection() {
        // Arrange
        let manager = TtlManager::new();
        let table = "overflow_test_table";
        let key = 333i64;
        // 使用一个可能溢出的超大值
        let ttl_secs = u64::MAX;

        // Act - 不应该 panic
        manager.register(table, key, ttl_secs);

        // Assert - 应该成功注册（回退到100年）
        assert!(manager.has_ttl(table, key));
        assert!(manager.is_alive(table, key));

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试接近溢出边界的 TTL
    #[test]
    fn test_register_near_overflow_boundary() {
        // Arrange
        let manager = TtlManager::new();
        let table = "boundary_table";
        let key = 444i64;
        // 接近 u64::MAX 但不会溢出的值
        let ttl_secs = u64::MAX - 1000;

        // Act - 不应该 panic
        manager.register(table, key, ttl_secs);

        // Assert
        assert!(manager.has_ttl(table, key));

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试 100 年的 TTL（回退值）
    #[test]
    fn test_register_hundred_years_ttl() {
        // Arrange
        let manager = TtlManager::new();
        let table = "long_ttl_table";
        let key = 555i64;
        let ttl_secs = 100u64 * 365 * 24 * 3600; // 100 years

        // Act
        manager.register(table, key, ttl_secs);

        // Assert
        assert!(manager.has_ttl(table, key));
        assert!(manager.is_alive(table, key));

        // Cleanup
        manager.remove(table, key);
    }
}

#[cfg(test)]
mod ttl_lifecycle_tests {
    use super::*;

    /// 测试 TTL 过期检查
    #[test]
    fn test_ttl_expiration_after_time() {
        // Arrange
        let manager = TtlManager::new();
        let table = "expire_table";
        let key = 666i64;
        let ttl_secs = 1u64;

        // Act
        manager.register(table, key, ttl_secs);

        // Assert - 刚注册时应该未过期
        assert!(!manager.is_expired(table, key));
        assert!(manager.is_alive(table, key));

        // 等待过期
        thread::sleep(Duration::from_secs(2));

        // Assert - 过期后应该标记为过期
        assert!(manager.is_expired(table, key),
               "TTL 应该已过期");
        assert!(!manager.is_alive(table, key),
               "过期的 key 不应该存活");

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试 TTL 移除操作
    #[test]
    fn test_remove_ttl() {
        // Arrange
        let manager = TtlManager::new();
        let table = "remove_table";
        let key = 777i64;
        manager.register(table, key, 10u64);

        // Act
        manager.remove(table, key);

        // Assert - 移除后不应该有 TTL
        assert!(!manager.has_ttl(table, key));
        assert!(!manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));
    }

    /// 测试移除不存在的 TTL（不应该 panic）
    #[test]
    fn test_remove_nonexistent_ttl_does_not_panic() {
        // Arrange
        let manager = TtlManager::new();
        let table = "nonexistent_table";
        let key = 888i64;

        // Act - 移除不存在的 TTL
        manager.remove(table, key);

        // Assert - 不应该 panic，只是无操作
        assert!(!manager.has_ttl(table, key));
    }

    /// 测试 TTL 存在性检查
    #[test]
    fn test_has_ttl_function() {
        // Arrange
        let manager = TtlManager::new();
        let table = "has_ttl_table";
        let key = 999i64;

        // Act & Assert - 注册前不应该有 TTL
        assert!(!manager.has_ttl(table, key));

        // 注册 TTL
        manager.register(table, key, 10u64);
        assert!(manager.has_ttl(table, key));

        // 移除 TTL
        manager.remove(table, key);
        assert!(!manager.has_ttl(table, key));
    }

    /// 测试 is_alive 和 is_expired 的关系
    #[test]
    fn test_is_alive_vs_is_expired_relationship() {
        // Arrange
        let manager = TtlManager::new();
        let table = "relationship_table";
        let key = 1010i64;
        let ttl_secs = 1u64;

        // Act
        manager.register(table, key, ttl_secs);

        // Assert - 存活时：is_alive=true, is_expired=false
        assert!(manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));

        // 等待过期
        thread::sleep(Duration::from_secs(2));

        // Assert - 过期后：is_alive=false, is_expired=true
        assert!(!manager.is_alive(table, key));
        assert!(manager.is_expired(table, key));

        // Cleanup
        manager.remove(table, key);
    }
}

#[cfg(test)]
mod ttl_edge_case_tests {
    use super::*;

    /// 测试特殊表名
    #[test]
    fn test_ttl_with_special_table_names() {
        // Arrange
        let manager = TtlManager::new();
        let table_names = vec![
            "table-with-dash",
            "table_with_underscore",
            "table.with.dots",
            "table@symbol",
            "表_中文",
        ];
        let key = 1020i64;

        // Act & Assert
        for table in table_names {
            manager.register(table, key, 5u64);
            assert!(manager.has_ttl(table, key),
                   "表 '{}' 的 key 应该有 TTL", table);
            manager.remove(table, key);
        }
    }

    /// 测试特殊的 key 值
    #[test]
    fn test_ttl_with_special_key_values() {
        // Arrange
        let manager = TtlManager::new();
        let table = "special_key_table";
        let special_keys = vec![
            0i64,
            -1i64,
            i64::MAX,
            i64::MIN,
        ];

        // Act & Assert
        for key in special_keys {
            manager.register(table, key, 5u64);
            assert!(manager.has_ttl(table, key),
                   "Key {} 应该有 TTL", key);
            manager.remove(table, key);
        }
    }

    /// 测试极长表名
    #[test]
    fn test_ttl_with_very_long_table_name() {
        // Arrange
        let manager = TtlManager::new();
        let long_table = "a".repeat(10000);
        let key = 1030i64;

        // Act
        manager.register(&long_table, key, 5u64);

        // Assert
        assert!(manager.has_ttl(&long_table, key));

        // Cleanup
        manager.remove(&long_table, key);
    }

    /// 测试空表名
    #[test]
    fn test_ttl_with_empty_table_name() {
        // Arrange
        let manager = TtlManager::new();
        let empty_table = "";
        let key = 1040i64;

        // Act - 不应该 panic
        manager.register(empty_table, key, 5u64);

        // Assert - 空表名也能正常工作
        assert!(manager.has_ttl(empty_table, key));

        // Cleanup
        manager.remove(empty_table, key);
    }

    /// 测试连续的 TTL 注册和移除
    #[test]
    fn test_continuous_register_and_remove() {
        // Arrange
        let manager = TtlManager::new();
        let table = "continuous_table";
        let base_key = 2000i64;

        // Act & Assert
        for i in 0..100 {
            let key = base_key + i;
            manager.register(table, key, 10u64);
            assert!(manager.has_ttl(table, key),
                   "Iteration {}: 应该有 TTL", i);
            manager.remove(table, key);
            assert!(!manager.has_ttl(table, key),
                   "Iteration {}: 移除后不应该有 TTL", i);
        }
    }

    /// 测试大量并发的 TTL 注册
    #[test]
    fn test_bulk_ttl_registration() {
        // Arrange
        let manager = TtlManager::new();
        let table = "bulk_table";
        let key_count = 1000;

        // Act
        for i in 0..key_count {
            let key = i as i64;
            manager.register(table, key, 10u64);
        }

        // Assert - 验证所有 key 都有 TTL
        for i in 0..key_count {
            let key = i as i64;
            assert!(manager.has_ttl(table, key),
                   "Key {} 应该有 TTL", key);
        }

        // Cleanup
        for i in 0..key_count {
            let key = i as i64;
            manager.remove(table, key);
        }
    }
}

#[cfg(test)]
mod ttl_concurrency_tests {
    use super::*;

    /// 测试多线程并发注册 TTL
    #[test]
    fn test_concurrent_ttl_registration() {
        // Arrange
        let manager = Arc::new(TtlManager::new());
        let table = "concurrent_reg_table";
        let num_threads = 10;
        let keys_per_thread = 100;

        // Act
        let mut handles = vec![];
        for thread_id in 0..num_threads {
            let table = table.to_string();
            let manager_clone = Arc::clone(&manager);
            let handle = thread::spawn(move || {
                for i in 0..keys_per_thread {
                    let key = (thread_id * keys_per_thread + i) as i64;
                    manager_clone.register(&table, key, 10u64);
                }
            });
            handles.push(handle);
        }

        // 等待所有线程完成
        for handle in handles {
            handle.join().expect("线程应该成功完成");
        }

        // Assert - 验证所有 key 都有 TTL
        for thread_id in 0..num_threads {
            for i in 0..keys_per_thread {
                let key = (thread_id * keys_per_thread + i) as i64;
                assert!(manager.has_ttl(table, key),
                       "Thread {} Key {} 应该有 TTL", thread_id, key);
            }
        }

        // Cleanup
        for thread_id in 0..num_threads {
            for i in 0..keys_per_thread {
                let key = (thread_id * keys_per_thread + i) as i64;
                manager.remove(table, key);
            }
        }
    }

    /// 测试并发读写 TTL 状态
    #[test]
    fn test_concurrent_read_write_ttl_status() {
        // Arrange
        let manager = Arc::new(TtlManager::new());
        let table = "concurrent_rw_table";
        let key = 5000i64;
        manager.register(table, key, 10u64);

        let num_threads = 20;

        // Act - 并发读取和写入
        let mut handles = vec![];
        for thread_id in 0..num_threads {
            let table = table.to_string();
            let manager_clone = Arc::clone(&manager);
            let handle = thread::spawn(move || {
                if thread_id % 2 == 0 {
                    // 偶数线程：读取操作
                    let has = manager_clone.has_ttl(&table, key);
                    let alive = manager_clone.is_alive(&table, key);
                    let expired = manager_clone.is_expired(&table, key);
                    // 返回统一类型：Result<(bool, bool, bool), bool>
                    Ok((has, alive, expired))
                } else {
                    // 奇数线程：重新注册 TTL
                    manager_clone.register(&table, key, 15u64);
                    // 返回 Err(bool) 表示写入操作
                    Err(true)
                }
            });
            handles.push(handle);
        }

        // Assert - 所有线程都应该成功完成
        for handle in handles {
            let result = handle.join().expect("线程应该成功完成");
            // 验证结果（根据线程类型）
            match result {
                Ok((has, _alive, _expired)) => {
                    // 读取线程的结果
                    assert!(has, "应该有 TTL");
                    // alive 和 expired 的状态取决于操作顺序
                }
                Err(_) => {
                    // 写入线程完成
                }
            }
        }

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试并发移除 TTL
    #[test]
    fn test_concurrent_ttl_removal() {
        // Arrange
        let manager = Arc::new(TtlManager::new());
        let table = "concurrent_remove_table";
        let key_count = 100;
        for i in 0..key_count {
            manager.register(table, i, 10u64);
        }

        // Act - 并发移除
        let mut handles = vec![];
        for i in 0..key_count {
            let table = table.to_string();
            let manager_clone = Arc::clone(&manager);
            let handle = thread::spawn(move || {
                manager_clone.remove(&table, i);
                manager_clone.has_ttl(&table, i)
            });
            handles.push(handle);
        }

        // Assert - 所有移除应该成功
        for handle in handles {
            let has_ttl_after = handle.join().expect("线程应该成功完成");
            assert!(!has_ttl_after, "移除后不应该有 TTL");
        }
    }
}

#[cfg(test)]
mod ttl_cleanup_worker_tests {
    use super::*;

    /// 测试 cleanup worker 的初始化
    #[test]
    fn test_cleanup_worker_initialization() {
        // Arrange & Act - 第一次调用 register 会初始化 worker
        let manager = TtlManager::new();
        let table = "worker_init_table";
        let key = 6000i64;

        // 第一次注册会触发 worker 初始化
        manager.register(table, key, 10u64);

        // Assert - worker 应该被初始化，TTL 应该正常工作
        assert!(manager.has_ttl(table, key));

        // Cleanup
        manager.remove(table, key);
    }

    /// 测试 cleanup worker 的持续运行
    #[test]
    fn test_cleanup_worker_continuous_operation() {
        // Arrange
        let manager = TtlManager::new();
        let table = "continuous_worker_table";
        let keys = vec![7000i64, 7001, 7002, 7003];
        let ttl_secs = 1u64;

        // Act - 注册多个短期 TTL
        for &key in keys.iter() {
            manager.register(table, key, ttl_secs);
        }

        // 等待 TTL 过期
        thread::sleep(Duration::from_secs(2));

        // Assert - 所有 TTL 应该已过期
        for &key in keys.iter() {
            assert!(manager.is_expired(table, key),
                   "Key {} 应该已过期", key);
        }

        // Cleanup
        for &key in keys.iter() {
            manager.remove(table, key);
        }
    }

    /// 测试 worker 处理大量 TTL 的性能
    #[test]
    fn test_worker_performance_with_many_ttls() {
        // Arrange
        let manager = TtlManager::new();
        let table = "performance_table";
        let key_count = 5000;

        // Act - 注册大量 TTL
        let start = Instant::now();
        for i in 0..key_count {
            let key = i as i64;
            manager.register(table, key, 10u64);
        }
        let registration_time = start.elapsed();

        // Assert - 注册应该在合理时间内完成
        assert!(registration_time.as_secs() < 5, "注册 {} 个TTL应该在5秒内完成", key_count);

        // Cleanup
        for i in 0..key_count {
            let key = i as i64;
            manager.remove(table, key);
        }
    }
}

#[cfg(test)]
mod ttl_integration_tests {
    use super::*;

    /// 测试完整的 TTL 生命周期
    #[test]
    fn test_complete_ttl_lifecycle() {
        // Arrange
        let manager = TtlManager::new();
        let table = "lifecycle_table";
        let key = 8000i64;
        let ttl_secs = 2u64;

        // 1. 注册前状态
        assert!(!manager.has_ttl(table, key));
        assert!(!manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));

        // 2. 注册 TTL
        manager.register(table, key, ttl_secs);
        assert!(manager.has_ttl(table, key));
        assert!(manager.is_alive(table, key));
        assert!(!manager.is_expired(table, key));

        // 3. 等待接近过期
        thread::sleep(Duration::from_secs(1));
        assert!(manager.is_alive(table, key));

        // 4. 等待完全过期
        thread::sleep(Duration::from_secs(2));
        assert!(manager.is_expired(table, key));
        assert!(!manager.is_alive(table, key));

        // 5. 移除 TTL
        manager.remove(table, key);
        assert!(!manager.has_ttl(table, key));
    }

    /// 测试多个 key 的不同过期时间
    #[test]
    fn test_multiple_keys_with_different_expiry_times() {
        // Arrange
        let manager = TtlManager::new();
        let table = "multi_expiry_table";
        let entries = vec![
            (1i64, 1u64),   // 1秒
            (2i64, 2u64),   // 2秒
            (3i64, 3u64),   // 3秒
        ];

        // Act
        for &(key, ttl) in entries.iter() {
            manager.register(table, key, ttl);
        }

        // 等待1秒
        thread::sleep(Duration::from_secs(1));

        // Assert - key 1 应该过期，其他还活着
        assert!(manager.is_expired(table, 1));
        assert!(!manager.is_alive(table, 1));

        assert!(!manager.is_expired(table, 2));
        assert!(manager.is_alive(table, 2));

        assert!(!manager.is_expired(table, 3));
        assert!(manager.is_alive(table, 3));

        // Cleanup
        for &(key, _) in entries.iter() {
            manager.remove(table, key);
        }
    }

    /// 测试表隔离性
    #[test]
    fn test_table_isolation() {
        // Arrange
        let manager = TtlManager::new();
        let tables = vec!["table_a", "table_b", "table_c"];
        let key = 9000i64;

        // Act - 为每个表注册相同的 key
        for table in tables.iter() {
            manager.register(table, key, 10u64);
        }

        // Assert - 每个表的 key 都应该独立存活
        for table in tables.iter() {
            assert!(manager.has_ttl(table, key),
                   "Table {} 的 key {} 应该有 TTL", table, key);
        }

        // 移除一个表的 key
        manager.remove(tables[0], key);

        // Assert - 只有被移除的表没有 TTL，其他表仍有
        assert!(!manager.has_ttl(tables[0], key));
        assert!(manager.has_ttl(tables[1], key));
        assert!(manager.has_ttl(tables[2], key));

        // Cleanup
        manager.remove(tables[1], key);
        manager.remove(tables[2], key);
    }
}
