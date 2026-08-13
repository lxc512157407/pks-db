use crate::storage::{RegionManager, RegionMeta, RegionState, StripeStats, ZoneMapCondition};
use std::collections::HashMap;

#[test]
fn test_region_meta_basic() {
    let meta = RegionMeta::new(0);
    assert_eq!(meta.state, RegionState::Active);
    assert_eq!(meta.record_count, 0);
    assert!(!meta.should_seal());
}

#[test]
fn test_region_seal_trigger() {
    let mut meta = RegionMeta::with_capacity(0, 3, 64);
    assert!(!meta.record_write(100));
    assert!(!meta.record_write(200));
    assert!(meta.record_write(300)); // 第 3 次写入触发封印
    assert_eq!(meta.record_count, 3);
    assert_eq!(meta.avg_value_size, 200); // (100+200+300)/3
}

#[test]
fn test_region_dead_ratio() {
    let mut meta = RegionMeta::new(0);
    assert_eq!(meta.dead_ratio(), 0.0);
    meta.record_count = 10;
    meta.dead_count = 3;
    assert!((meta.dead_ratio() - 0.3).abs() < 0.01);
    assert!(!meta.needs_gc()); // 30% < 50%，且状态为 Active（非 Sealed）
    meta.state = RegionState::Sealed; // 只有已封印 Region 才需要 GC
    meta.dead_count = 6;
    assert!(meta.needs_gc()); // 60% > 50%，且状态为 Sealed
}

#[test]
fn test_region_manager_seal_rotate() {
    let mgr = RegionManager::with_config(2, 64);
    assert_eq!(mgr.active_region_id(), 0);

    let (_, seal1) = mgr.record_write(50);
    assert!(!seal1);
    let (_, seal2) = mgr.record_write(100);
    assert!(seal2); // 第 2 次写入触发封印

    let new_id = mgr.seal_and_rotate();
    assert_eq!(new_id, 1);
    assert_eq!(mgr.active_region_id(), 1);

    // 旧 Region 应处于 Sealing 状态
    let old = mgr.get_region(0).unwrap();
    assert_eq!(old.state, RegionState::Sealing);
}

#[test]
fn test_region_manager_complete_seal() {
    let mgr = RegionManager::with_config(1, 2);

    mgr.record_write(50);
    mgr.seal_and_rotate();

    // 用 Stripe 统计完成封印
    let stats = vec![StripeStats {
        stripe_id: 0,
        record_count: 1,
        field_min: HashMap::from([("age".into(), serde_json::json!(25))]),
        field_max: HashMap::from([("age".into(), serde_json::json!(25))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    let region = mgr.get_region(0).unwrap();
    assert_eq!(region.state, RegionState::Sealed);
    assert_eq!(region.stripe_stats.len(), 1);
}

#[test]
fn test_zone_map_pruning() {
    let mgr = RegionManager::with_config(100, 64);

    // 封印 region 0，age 范围 [20, 40]
    let stats = vec![StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
        field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
        field_null_count: HashMap::new(),
    }];

    // 手动设置：封印 region 0
    mgr.seal_and_rotate(); // 创建 region 1，region 0 → Sealing
    mgr.complete_seal(0, stats);

    // 查询 age > 50：region 0 max 为 40 → 应被裁剪
    let matching = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(50)));
    assert_eq!(matching, vec![1]); // 仅活跃 region 1

    // 查询 age > 30：region 0 max 为 40 → 可能匹配
    let matching = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(30)));
    assert!(matching.contains(&0)); // 已封印 region 0 包含在内
    assert!(matching.contains(&1)); // 活跃 region 1 总是包含
}

#[test]
fn test_zone_map_condition_eq() {
    let cond = ZoneMapCondition::Eq(serde_json::json!(30));
    assert!(cond.might_match(&serde_json::json!(20), &serde_json::json!(40))); // 20 <= 30 <= 40
    assert!(!cond.might_match(&serde_json::json!(31), &serde_json::json!(40))); // 31 > 30
    assert!(!cond.might_match(&serde_json::json!(10), &serde_json::json!(29))); // 29 < 30
}

#[test]
fn test_zone_map_condition_between() {
    let cond = ZoneMapCondition::Between(serde_json::json!(25), serde_json::json!(35));
    assert!(cond.might_match(&serde_json::json!(20), &serde_json::json!(40))); // 有重叠
    assert!(cond.might_match(&serde_json::json!(30), &serde_json::json!(50))); // 有重叠
    assert!(!cond.might_match(&serde_json::json!(40), &serde_json::json!(50))); // 无重叠
}

#[test]
fn test_stripe_for_record() {
    let meta = RegionMeta::with_capacity(0, 10000, 64);
    assert_eq!(meta.stripe_for_record(0), 0);
    assert_eq!(meta.stripe_for_record(63), 0);
    assert_eq!(meta.stripe_for_record(64), 1);
    assert_eq!(meta.stripe_for_record(128), 2);
}

#[test]
fn test_total_record_count() {
    let mgr = RegionManager::with_config(1000, 64);
    mgr.record_write(50);
    mgr.record_write(100);
    mgr.record_write(150);
    assert_eq!(mgr.total_record_count(), 3);
}

// ── 布隆过滤器集成测试 ──────────────────────────────────────

#[test]
fn test_bloom_filter_in_region_meta_default() {
    let meta = RegionMeta::new(0);
    // 默认 bloom_filters 为空
    assert!(meta.bloom_filters.fields().is_empty());
}

#[test]
fn test_set_bloom_filters() {
    use crate::storage::bloom::FieldBloomFilters;

    let mgr = RegionManager::with_config(1, 64);
    mgr.record_write(50);
    mgr.seal_and_rotate();
    mgr.complete_seal(0, vec![]);

    // 设置布隆过滤器
    let mut bf = FieldBloomFilters::new();
    bf.insert("status", "active", 100);
    bf.insert("status", "inactive", 100);
    bf.insert("category", "electronics", 100);
    mgr.set_bloom_filters(0, bf);

    // 验证已设置
    let region = mgr.get_region(0).unwrap();
    assert!(region.bloom_filters.might_contain("status", "active"));
    assert!(region.bloom_filters.might_contain("status", "inactive"));
    assert!(!region.bloom_filters.might_contain("status", "banned"));
}

#[test]
fn test_bloom_prune_regions_basic() {
    use crate::storage::bloom::FieldBloomFilters;

    let mgr = RegionManager::with_config(10, 64);

    // region 0：写满后封印
    for _ in 0..10 {
        mgr.record_write(50);
    }
    // 第 10 次 record_write 返回 should_seal=true
    let new_id = mgr.seal_and_rotate(); // region 0 → Sealing，region 1 → Active
    assert_eq!(new_id, 1);

    let stats = vec![StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
        field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    // 设置布隆过滤器：region 0 包含 status=active 和 status=inactive
    let mut bf = FieldBloomFilters::new();
    bf.insert("status", "active", 100);
    bf.insert("status", "inactive", 100);
    mgr.set_bloom_filters(0, bf);

    // bloom_prune：status=active → region 0（bloom 说可能有）+ region 1（活跃）
    let result = mgr.bloom_prune_regions("status", "active");
    assert!(result.contains(&0));
    assert!(result.contains(&1));

    // bloom_prune：status=banned → region 0 被裁剪（bloom 说没有），region 1 保留
    let result = mgr.bloom_prune_regions("status", "banned");
    assert!(!result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn test_bloom_prune_no_bloom_data() {
    let mgr = RegionManager::with_config(10, 64);
    for _ in 0..10 {
        mgr.record_write(50);
    }
    mgr.seal_and_rotate();
    mgr.complete_seal(0, vec![]);
    // 未设置 bloom_filters → 保守返回 true（包含所有 region）

    let result = mgr.bloom_prune_regions("status", "active");
    assert!(result.contains(&0)); // 无 bloom → 保守包含
    assert!(result.contains(&1)); // 活跃 region
}

#[test]
fn test_bloom_prune_combined_with_zone_map() {
    use crate::storage::bloom::FieldBloomFilters;

    let mgr = RegionManager::with_config(10, 64);
    for _ in 0..10 {
        mgr.record_write(50);
    }
    let new_id = mgr.seal_and_rotate();
    assert_eq!(new_id, 1);

    let stats = vec![StripeStats {
        stripe_id: 0,
        record_count: 10,
        field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
        field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
        field_null_count: HashMap::new(),
    }];
    mgr.complete_seal(0, stats);

    // 布隆过滤器：region 0 包含 status=active
    let mut bf = FieldBloomFilters::new();
    bf.insert("status", "active", 100);
    mgr.set_bloom_filters(0, bf);

    // Zone Map：age > 50 → region 0 被裁剪（max=40 < 50）
    let zm_result = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(50)));
    assert!(!zm_result.contains(&0));
    assert!(zm_result.contains(&1));

    // Bloom：status=active → region 0 保留（bloom 说可能有）
    let bloom_result = mgr.bloom_prune_regions("status", "active");
    assert!(bloom_result.contains(&0));
    assert!(bloom_result.contains(&1));

    // Bloom：status=banned → region 0 被裁剪
    let bloom_result = mgr.bloom_prune_regions("status", "banned");
    assert!(!bloom_result.contains(&0));
    assert!(bloom_result.contains(&1));
}

#[test]
fn test_bloom_filter_serde_roundtrip() {
    use crate::storage::bloom::FieldBloomFilters;

    let mgr = RegionManager::with_config(1, 64);
    mgr.record_write(50);
    mgr.seal_and_rotate();
    mgr.complete_seal(0, vec![]);

    let mut bf = FieldBloomFilters::new();
    bf.insert("name", "alice", 50);
    bf.insert("name", "bob", 50);
    mgr.set_bloom_filters(0, bf);

    // 序列化 → 反序列化
    let region = mgr.get_region(0).unwrap();
    let json = serde_json::to_string(&region).unwrap();
    let restored: RegionMeta = serde_json::from_str(&json).unwrap();

    assert!(restored.bloom_filters.might_contain("name", "alice"));
    assert!(restored.bloom_filters.might_contain("name", "bob"));
    assert!(!restored.bloom_filters.might_contain("name", "charlie"));
}

// ========================================================================
// bitcask::RegionMeta → region::RegionMeta 转换测试
// ========================================================================

#[test]
fn test_bitcask_region_to_region_meta_conversion() {
    use crate::storage::bitcask::region::types::{
        FieldZoneMap, RegionMeta as BitcaskRegionMeta, RegionState as BitcaskState,
    };

    // 直接构造 bitcask::RegionMeta（字段全 pub，可任意构造）
    let mut field_zones_by_ns = HashMap::new();
    let mut zone0 = FieldZoneMap::default();
    zone0.fields.insert(
        "age".into(),
        crate::storage::bitcask::region::types::FieldRange {
            min: Some(20.0),
            max: Some(40.0),
        },
    );
    field_zones_by_ns.insert(0, zone0);

    let bitcask_meta = BitcaskRegionMeta {
        id: 0,
        state: BitcaskState::Sealed,
        key_zone: Default::default(),
        field_zone: Default::default(),
        field_zones_by_ns,
        record_count: 10,
        file_size: 4096,
        sorted_indexes: HashMap::new(),
    };

    // 转换为 region::RegionMeta
    let region_meta: RegionMeta = bitcask_meta.into();
    assert_eq!(region_meta.region_id, 0);
    assert_eq!(region_meta.state, RegionState::Sealed);
    assert_eq!(region_meta.record_count, 10);
    assert_eq!(region_meta.stripe_stats.len(), 1);
    let stripe = &region_meta.stripe_stats[0];
    assert_eq!(stripe.field_min.get("age"), Some(&serde_json::json!(20.0)));
    assert_eq!(stripe.field_max.get("age"), Some(&serde_json::json!(40.0)));
}

#[test]
fn test_bitcask_region_to_sealed_region_meta() {
    use crate::storage::bitcask::region::types::{
        FieldZoneMap, RegionMeta as BitcaskRegionMeta, RegionState as BitcaskState,
    };

    let mut field_zones_by_ns = HashMap::new();
    let mut zone0 = FieldZoneMap::default();
    let mut age_range = crate::storage::bitcask::region::types::FieldRange::default();
    age_range.min = Some(18.0);
    age_range.max = Some(25.0);
    let mut score_range = crate::storage::bitcask::region::types::FieldRange::default();
    score_range.min = Some(60.5);
    score_range.max = Some(99.0);
    zone0.fields.insert("age".into(), age_range);
    zone0.fields.insert("score".into(), score_range);
    field_zones_by_ns.insert(0, zone0);

    let bitcask_meta = BitcaskRegionMeta {
        id: 0,
        state: BitcaskState::Sealed,
        key_zone: Default::default(),
        field_zone: Default::default(),
        field_zones_by_ns,
        record_count: 5,
        file_size: 2048,
        sorted_indexes: HashMap::new(),
    };

    let region_meta: RegionMeta = bitcask_meta.into();
    let backend_meta: crate::storage::pks_backend::SealedRegionMeta = region_meta.into();
    assert_eq!(backend_meta.region_id, 0);
    assert_eq!(
        backend_meta.field_ranges.get("age"),
        Some(&(Some(18.0), Some(25.0)))
    );
    assert_eq!(
        backend_meta.field_ranges.get("score"),
        Some(&(Some(60.5), Some(99.0)))
    );
}
