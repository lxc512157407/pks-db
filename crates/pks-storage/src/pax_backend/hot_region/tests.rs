//! tests（自 hot_region.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

#[test]
fn hot_entry_heat_lifecycle() {
    let meta = HotEntryMeta::with_ttl(5000);
    assert_eq!(meta.ref_count(), 0, "初始为冷区");

    meta.heat_up();
    assert!(meta.is_hot(), "访问加一 → 热点");
    assert_eq!(meta.ref_count(), 1);

    meta.heat_up();
    assert_eq!(meta.ref_count(), 1, "已是热点，保持");

    meta.cool_down();
    assert!(!meta.is_hot(), "TTL 冷却 → 冷区");
    assert_eq!(meta.ref_count(), 0);
}

#[test]
fn hot_entry_heat_no_underflow() {
    let meta = HotEntryMeta::new();
    meta.cool_down();
    meta.cool_down();
    meta.cool_down();
    assert_eq!(meta.ref_count(), 0, "冷区不应下溢");
}

#[test]
fn hot_entry_ewma_decay() {
    let meta = HotEntryMeta::with_ttl(5000);
    // 首次 freq = α = 0.3
    assert!((meta.access_freq() - 0.3).abs() < 0.01);

    // touch 后 freq = α + (1-α)*old = 0.3 + 0.7*0.3 = 0.51
    meta.touch(5000);
    assert!((meta.access_freq() - 0.51).abs() < 0.01);

    // 再 touch：0.3 + 0.7*0.51 = 0.657
    meta.touch(5000);
    assert!((meta.access_freq() - 0.657).abs() < 0.01);
}

#[test]
fn hot_entry_evictable_checks() {
    // 用 expires_at=1（epoch 早期）确保已过期
    let meta = HotEntryMeta::with_ttl(0);
    // 手动设 expires_at 到过去（确保 is_expired 为 true）
    meta.expires_at.store(1, Ordering::Release);

    meta.heat_up();
    assert!(!meta.is_evictable(), "热点时不可淘汰");

    meta.cool_down();
    assert!(meta.is_evictable(), "热度==0 且过期 → 可淘汰");
}

#[test]
fn heat_predictor_ttl_adjustment() {
    let pred = HeatPredictor::new();
    let initial_ttl = pred.ttl_ms();

    // 模拟 50 次淘汰，全部 hit（TTL 太短）
    for _ in 0..50 {
        pred.record_eviction(true);
    }

    let adjusted = pred.ttl_ms();
    assert!(
        adjusted > initial_ttl,
        "淘汰命中率高 → TTL 应延长: {} -> {}",
        initial_ttl,
        adjusted
    );
}

#[test]
fn hot_region_manager_heat() {
    let mgr = HotRegionManager::new();

    // 注册一个 key（注册即加热成热点）
    mgr.register("users", 42);
    assert!(mgr.is_hot("users", 42), "注册后即为热点");

    // heat_up（重复加热保持热点）
    assert!(mgr.heat_up("users", 42));
    assert!(mgr.is_hot("users", 42));

    mgr.cool_down("users", 42);
    assert!(!mgr.is_hot("users", 42), "冷却后为冷区");

    // 未注册的 key
    assert!(!mgr.heat_up("orders", 99));
}

#[test]
fn hot_region_manager_collect_evictable() {
    let mgr = HotRegionManager::new();

    // 注册一个 key，expires_at 设到过去（已过期）
    let _k = "evict_me";
    {
        let mut entries = mgr.entries.write();
        let expired = HotEntryMeta::with_ttl(0);
        expired.expires_at.store(1, Ordering::Release); // epoch=1，确保过期
        entries.insert(HotRegionManager::entry_key("t", 1), expired);
        entries.insert(
            HotRegionManager::entry_key("t", 2),
            HotEntryMeta::with_ttl(60_000), // 不会过期
        );
    }

    let evictable = mgr.collect_evictable();
    assert_eq!(evictable.len(), 1, "只有 key=1 可淘汰（key=2 未过期）");
    assert_eq!(evictable[0].0, "t");
    assert_eq!(evictable[0].1, 1);
}
