//! TTL 边界/异常驱动测试 — ROUND-BugHunt-09
//!
//! 目标：测出 ttl.rs 的边界值异常。
//! 核心不变量：register 后 is_alive 应返回 true，过期后 is_expired 应返回 true。

use crate::storage::ttl::TtlManager;
use std::thread;
use std::time::Duration;

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·ttl_secs=0 早返回）
// ══════════════════════════════════════════════════════════════

/// ttl_secs=0 时 register 直接返回，不注册 TTL。
#[test]
fn bughunt09_register_zero_ttl_no_registration() {
    let manager = TtlManager::new();
    manager.register("test_table_zero", 1, 0);

    // ttl_secs=0 → 不注册 → has_ttl 返回 false
    assert!(
        !manager.has_ttl("test_table_zero", 1),
        "ttl_secs=0 不应注册 TTL"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·超大 ttl_secs）
// ══════════════════════════════════════════════════════════════

/// ttl_secs=u64::MAX 时 checked_add 溢出，回退到 100 年。
/// 不变量：不应 panic，应正常注册。
#[test]
fn bughunt09_register_max_ttl_no_panic() {
    let manager = TtlManager::new();
    manager.register("test_table_max", 1, u64::MAX);

    assert!(
        manager.has_ttl("test_table_max", 1),
        "u64::MAX ttl_secs 应回退到 100 年，但应注册"
    );
    assert!(
        manager.is_alive("test_table_max", 1),
        "u64::MAX ttl_secs 回退到 100 年后应存活"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常 register + is_alive）
// ══════════════════════════════════════════════════════════════

/// 正常 register 后 is_alive 应返回 true。
#[test]
fn bughunt09_register_then_alive() {
    let manager = TtlManager::new();
    manager.register("test_table_normal", 1, 3600);

    assert!(
        manager.has_ttl("test_table_normal", 1),
        "register 后 has_ttl 应返回 true"
    );
    assert!(
        manager.is_alive("test_table_normal", 1),
        "register 后 is_alive 应返回 true"
    );
    assert!(
        !manager.is_expired("test_table_normal", 1),
        "register 后未过期"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·短 TTL 过期）
// ══════════════════════════════════════════════════════════════

/// 注册短 TTL（1 秒），等待过期后应表现为「已过期」。
///
/// 注意：TTL 注册表是进程级全局 `static`（S-3 TODO：instance-ize），
/// 测试套件并行运行时共享同一张表。后台 cleanup worker 每 60 秒清理一次过期项，
/// 也有其他短 TTL 测试（如 cleanup_expired_retains_alive）会直接调用 cleanup_expired()。
/// 因此 1 秒 TTL 过期后，本测试查询时条目可能仍存在（is_expired=true），
/// 也可能已被并行 cleanup 移除（has_ttl=false）。两者都表示「已过期/清理」语义。
/// 此处用唯一 key 避免与其他测试碰撞，断言放宽到「已过期 OR 已清理」。
#[test]
fn bughunt09_short_ttl_expires() {
    let manager = TtlManager::new();
    // 唯一 key：防止与其他并行测试的 TTL 条目碰撞
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let table = format!("test_table_short_{}", unique);
    manager.register(&table, 1, 1); // 1 秒过期

    assert!(manager.is_alive(&table, 1), "1 秒 TTL 初始应存活");

    // 等待 2 秒（Windows thread::sleep 精度约 15ms，给 1 秒余量避免 flaky）
    thread::sleep(Duration::from_millis(2000));

    // 过期后的两种合法表现（全局表 + 并行 cleanup worker）：
    //   (a) 条目仍在表里 → is_expired 返回 true
    //   (b) 条目已被 cleanup worker / 其他 cleanup_expired() 调用移除 → has_ttl 返回 false
    // 两者都验证「1 秒 TTL 不再 alive」这一核心不变量。
    let expired_or_cleaned = manager.is_expired(&table, 1) || !manager.has_ttl(&table, 1);
    assert!(
        expired_or_cleaned,
        "2 秒后 1 秒 TTL 应已过期或被清理（is_expired={}, has_ttl={}）",
        manager.is_expired(&table, 1),
        manager.has_ttl(&table, 1)
    );
    assert!(!manager.is_alive(&table, 1), "2 秒后 1 秒 TTL 不应存活");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·负 key 值）
// ══════════════════════════════════════════════════════════════

/// i64 key 可以是负数，format! 正常处理。
#[test]
fn bughunt09_negative_key_no_panic() {
    let manager = TtlManager::new();
    manager.register("test_table_neg", -999999, 3600);

    assert!(
        manager.has_ttl("test_table_neg", -999999),
        "负 key 应正常注册"
    );
    assert!(manager.is_alive("test_table_neg", -999999), "负 key 应存活");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·i64::MIN/MAX key）
// ══════════════════════════════════════════════════════════════

/// i64::MIN 和 i64::MAX key 应正常处理。
#[test]
fn bughunt09_extreme_keys_no_panic() {
    let manager = TtlManager::new();
    manager.register("test_table_extreme", i64::MIN, 3600);
    manager.register("test_table_extreme", i64::MAX, 3600);

    assert!(
        manager.has_ttl("test_table_extreme", i64::MIN),
        "i64::MIN key 应正常注册"
    );
    assert!(
        manager.has_ttl("test_table_extreme", i64::MAX),
        "i64::MAX key 应正常注册"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空 table 名）
// ══════════════════════════════════════════════════════════════

/// 空 table 名应正常处理。
#[test]
fn bughunt09_empty_table_name_no_panic() {
    let manager = TtlManager::new();
    manager.register("", 1, 3600);

    assert!(manager.has_ttl("", 1), "空 table 名应正常注册");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·remove + has_ttl）
// ══════════════════════════════════════════════════════════════

/// remove 后 has_ttl 返回 false。
#[test]
fn bughunt09_remove_then_no_ttl() {
    let manager = TtlManager::new();
    manager.register("test_table_remove", 1, 3600);
    assert!(manager.has_ttl("test_table_remove", 1));

    manager.remove("test_table_remove", 1);

    assert!(
        !manager.has_ttl("test_table_remove", 1),
        "remove 后 has_ttl 应返回 false"
    );
    assert!(
        !manager.is_expired("test_table_remove", 1),
        "remove 后 is_expired 应返回 false（未注册 TTL）"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·invalidate_table 清理整表）
// ══════════════════════════════════════════════════════════════

/// invalidate_table 清理指定表的所有 TTL。
#[test]
fn bughunt09_invalidate_table_clears_all() {
    let manager = TtlManager::new();
    manager.register("test_table_invalidate", 1, 3600);
    manager.register("test_table_invalidate", 2, 3600);
    manager.register("test_table_invalidate", 3, 3600);

    assert!(manager.has_ttl("test_table_invalidate", 1));
    assert!(manager.has_ttl("test_table_invalidate", 2));
    assert!(manager.has_ttl("test_table_invalidate", 3));

    manager.invalidate_table("test_table_invalidate");

    assert!(
        !manager.has_ttl("test_table_invalidate", 1),
        "invalidate_table 后 key 1 应清除"
    );
    assert!(
        !manager.has_ttl("test_table_invalidate", 2),
        "invalidate_table 后 key 2 应清除"
    );
    assert!(
        !manager.has_ttl("test_table_invalidate", 3),
        "invalidate_table 后 key 3 应清除"
    );
}

/// invalidate_table 不影响其他表。
#[test]
fn bughunt09_invalidate_table_isolated() {
    let manager = TtlManager::new();
    manager.register("table_a", 1, 3600);
    manager.register("table_b", 1, 3600);

    manager.invalidate_table("table_a");

    assert!(!manager.has_ttl("table_a", 1), "table_a 应被清除");
    assert!(manager.has_ttl("table_b", 1), "table_b 不应受影响");
}

/// invalidate_table 前缀匹配安全性：不应误清理 "test" 表时也清理 "test_backup" 表。
#[test]
fn bughunt09_invalidate_table_prefix_safety() {
    let manager = TtlManager::new();
    manager.register("test", 1, 3600);
    manager.register("test_backup", 1, 3600);

    manager.invalidate_table("test");

    // invalidate_table 用 prefix="test:"，所以 "test_backup:1" 不受影响
    assert!(!manager.has_ttl("test", 1), "test 表应被清除");
    assert!(
        manager.has_ttl("test_backup", 1),
        "test_backup 表不应被误清（prefix='test:' vs 'test_backup:'）"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·cleanup_expired 清理过期项）
// ══════════════════════════════════════════════════════════════

/// cleanup_expired 清理过期 TTL，保留未过期项。
#[test]
fn bughunt09_cleanup_expired_retains_alive() {
    let manager = TtlManager::new();
    manager.register("test_cleanup_alive", 1, 3600); // 未过期
    manager.register("test_cleanup_expired", 1, 1); // 1 秒过期

    // 等待过期
    thread::sleep(Duration::from_millis(1200));

    manager.cleanup_expired();

    assert!(manager.has_ttl("test_cleanup_alive", 1), "未过期项应保留");
    assert!(
        !manager.has_ttl("test_cleanup_expired", 1),
        "过期项应被 cleanup 清理"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·未注册 key 的查询）
// ══════════════════════════════════════════════════════════════

/// 未注册 TTL 的 key，is_expired 返回 false。
#[test]
fn bughunt09_unregistered_key_not_expired() {
    let manager = TtlManager::new();
    assert!(
        !manager.is_expired("nonexistent_table", 999),
        "未注册 TTL 的 key 不应过期"
    );
}

/// 未注册 TTL 的 key，is_alive 返回 false。
#[test]
fn bughunt09_unregistered_key_not_alive() {
    let manager = TtlManager::new();
    assert!(
        !manager.is_alive("nonexistent_table", 999),
        "未注册 TTL 的 key 不应 alive"
    );
}
