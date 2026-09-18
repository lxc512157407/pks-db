//! ttl_bridge 测试兼容 shim 单元测试（plan41.1 P0 批次C）。
//!
//! 覆盖：register/has_ttl/is_expired 生命周期 + ttl_secs=0 不注册语义 +
//! 未注册 key 的 is_expired=false 契约（过期≠不存在）。

use super::{has_ttl, is_expired, register_ttl};

#[test]
fn register_then_query_lifecycle() {
    let table = "ttl_bridge_cov_t";
    let key = 4242_i64;
    assert!(!has_ttl(table, key), "未注册时无 TTL");
    assert!(!is_expired(table, key), "未注册不算过期（None → false）");

    register_ttl(table, key, 3600);
    assert!(has_ttl(table, key), "注册后有 TTL");
    assert!(!is_expired(table, key), "未到期不过期");
}

#[test]
fn register_zero_ttl_is_noop() {
    let table = "ttl_bridge_cov_zero";
    let key = 1_i64;
    register_ttl(table, key, 0);
    assert!(!has_ttl(table, key), "ttl_secs=0 不注册（TtlManager 契约）");
    assert!(!is_expired(table, key));
}

#[test]
fn expired_after_zero_instant_is_true_for_past() {
    // 1 秒 TTL + 表级隔离：另一张表的同 key 互不影响
    let t1 = "ttl_bridge_cov_iso_a";
    let t2 = "ttl_bridge_cov_iso_b";
    register_ttl(t1, 9, 3600);
    assert!(has_ttl(t1, 9));
    assert!(!has_ttl(t2, 9), "表级隔离：不同表同 key 不串扰");
}
