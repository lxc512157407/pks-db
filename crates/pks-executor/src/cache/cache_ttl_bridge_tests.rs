//! cache/ttl_bridge.rs 覆盖率驱动测试
//!
//! 对标源文件：src/cache/ttl_bridge.rs（register_ttl / has_ttl / is_expired）。
//! 覆盖目标：100%（三个 public 转发函数全分支）。
//!
//! 设计要点：
//! - ttl_bridge 委托 storage::ttl 的一个静态 `TtlManager` 实例（Lazy，
//!   仅测试 shim；生产路径已改走 PksDb 注入的实例，S-3 instance-ize），
//!   测试通过转发 API 验证转发行为正确，不直接调用 storage::ttl。
//! - 全局状态隔离：每个测试用原子计数器生成唯一 table 前缀，避免并行污染。
//! - 过期分支用真实短 TTL + sleep 验证转发（铁律 9：不造假覆盖）。
//!
//! storage::ttl::TtlManager::register 内部分支：
//!   - ttl_secs == 0 → 直接 return（不注册）
//!   - 否则写入实例内部 expiry_map
//! has_ttl：键存在即 true
//! is_expired：
//!   - 无注册 → false
//!   - 已注册且 now >= expiry → true
//!   - 已注册且 now < expiry → false

use crate::cache::ttl_bridge::{has_ttl, is_expired, register_ttl};
use proptest::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// 全局唯一 table 前缀计数器，保证各测试用例 table 名不冲突。
static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_table(tag: &str) -> String {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    format!("ttlb_{}_{}_{:x}", tag, std::process::id(), n)
}

// ====================================================================
// register_ttl / has_ttl — 注册后可查询
// ====================================================================

/// 注册正向 TTL 后，has_ttl 返回 true。
#[test]
fn register_ttl_then_has_ttl_true() {
    // Arrange — 唯一 table/key，避免全局状态污染
    let table = unique_table("reg");
    let key = 1001;
    assert!(
        !has_ttl(&table, key),
        "前置：未注册应返回 false（若失败说明全局状态被污染，table 名应唯一）"
    );

    // Act
    register_ttl(&table, key, 3600);

    // Assert
    assert!(has_ttl(&table, key), "注册后 has_ttl 应返回 true");
}

/// 未注册的 table/key，has_ttl 返回 false。
#[test]
fn has_ttl_unregistered_returns_false() {
    // Arrange
    let table = unique_table("unreg");

    // Act + Assert
    assert!(!has_ttl(&table, 9999));
    assert!(!has_ttl(&table, 0), "key=0 未注册也应 false");
}

/// register_ttl ttl_secs=0 → 不注册（register 内部短路），has_ttl 保持 false。
#[test]
fn register_ttl_zero_secs_is_noop() {
    // Arrange
    let table = unique_table("zero");
    let key = 5;

    // Act — ttl_secs=0
    register_ttl(&table, key, 0);

    // Assert — 未写入
    assert!(!has_ttl(&table, key), "ttl_secs=0 不应注册");
}

// ====================================================================
// is_expired — 未过期 / 未注册
// ====================================================================

/// 刚注册的长 TTL，is_expired 返回 false（未过期）。
#[test]
fn is_expired_just_registered_not_expired() {
    // Arrange
    let table = unique_table("fresh");
    let key = 7;
    register_ttl(&table, key, 3600);

    // Act
    let expired = is_expired(&table, key);

    // Assert — 注册后立即检查，远未过期
    assert!(!expired, "刚注册的长 TTL 不应过期");
}

/// 未注册的 key，is_expired 返回 false。
#[test]
fn is_expired_unregistered_returns_false() {
    // Arrange
    let table = unique_table("unreg_exp");

    // Act + Assert
    assert!(!is_expired(&table, 1234), "未注册的 key 不算过期");
}

// ====================================================================
// 隔离性 — table / key 互不干扰
// ====================================================================

/// 同一 table 不同 key 互不干扰。
#[test]
fn ttl_isolated_per_key_within_table() {
    // Arrange
    let table = unique_table("keyiso");
    let key_a = 1;
    let key_b = 2;

    // Act — 只注册 key_a
    register_ttl(&table, key_a, 3600);

    // Assert — key_a 已注册，key_b 未注册
    assert!(has_ttl(&table, key_a), "key_a 已注册");
    assert!(!has_ttl(&table, key_b), "key_b 未注册，table 内 key 隔离");
    assert!(!is_expired(&table, key_b), "key_b 未注册，is_expired false");
}

/// 不同 table 同 key 互不干扰。
#[test]
fn ttl_isolated_per_table() {
    // Arrange
    let table_a = unique_table("tiso_a");
    let table_b = unique_table("tiso_b");
    let key = 42;

    // Act — 只注册 table_a
    register_ttl(&table_a, key, 3600);

    // Assert
    assert!(has_ttl(&table_a, key), "table_a 已注册");
    assert!(!has_ttl(&table_b, key), "table_b 未注册，table 间隔离");
}

// ====================================================================
// 过期转发 — 真实短 TTL + sleep 验证 is_expired 转发正确
// ====================================================================

/// 注册短 TTL，等待过期后 is_expired 转发返回 true；探测触发惰性清理。
///
/// 这是唯一能触发 is_expired=true 分支的方式（需真实时间流逝）。
/// 容忍 ±50ms 抖动，sleep 1100ms 覆盖 1s TTL。
///
/// 🔴-18.117 契约：is_expired 命中过期条目时顺手 cleanup_expired（惰性清理
/// 防内存泄漏）。故断言顺序固定：探测**前** has_ttl=true（记录仍在），
/// is_expired=true，探测**后** has_ttl=false（记录已被惰性清理）。
/// 生产消费方（delete.rs/update.rs 的 `!has_ttl || !is_expired`）与该语义
/// 兼容：条目被清 → has_ttl=false → 行按存活处理。
#[test]
fn is_expired_after_real_ttl_elapses() {
    // Arrange
    let table = unique_table("expire");
    let key = 9001;
    register_ttl(&table, key, 1);

    // Act — 等待过期（1s TTL + 100ms 余量）
    std::thread::sleep(std::time::Duration::from_millis(1100));

    // Assert — 探测前注册记录仍在（尚未被任何探测触碰）
    assert!(has_ttl(&table, key), "过期后、探测前注册记录仍在");
    // 转发的 is_expired 现在应为 true
    assert!(
        is_expired(&table, key),
        "1s TTL 经 1100ms 后应已过期（is_expired 转发正确）"
    );
    // 探测触发惰性清理（🔴-18.117），记录已移除
    assert!(
        !has_ttl(&table, key),
        "is_expired 探测后惰性清理应移除过期记录（🔴-18.117 契约）"
    );
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

// 任意正 TTL 注册后，has_ttl 恒为 true（注册即生效）。
proptest! {
    #[test]
    fn positive_ttl_register_implies_has_ttl(ttl in 1u64..10_000, key in 0i64..10_000) {
        // Arrange — 唯一 table（proptest 内不能用 unique_table 的自增，用固定 tag+输入哈希）
        let table = format!("pp_{}_{}_{}", std::process::id(), ttl, key);

        // Act
        register_ttl(&table, key, ttl);

        // Assert
        prop_assert!(has_ttl(&table, key), "正 TTL 注册后 has_ttl 应 true");
    }

    /// ttl_secs=0 恒为 no-op：任意 key 都不会被注册。
    #[test]
    fn zero_ttl_never_registers(key in -1000i64..1000) {
        // Arrange
        let table = format!("pz_{}_{}", std::process::id(), key);

        // Act
        register_ttl(&table, key, 0);

        // Assert
        prop_assert!(
            !has_ttl(&table, key),
            "ttl_secs=0 永不注册"
        );
    }
}
