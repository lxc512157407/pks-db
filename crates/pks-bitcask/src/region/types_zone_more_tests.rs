//! 顶层 region 模块补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 zone_map.rs 52.46%（六条件裁剪分支零散）、
//! types.rs 59.20%（状态机/死亡率/Debug/serde）、mod.rs 63.64%
//! （From<RegionMeta> for SealedRegionMeta 合并分支）。
//! 与 bitcask/region（引擎内运行时类型）区分：本目录是后端无关的 v0.5 Region 模型。

use crate::region::{
    GC_DEAD_RATIO_THRESHOLD, RegionMeta, RegionState, StripeStats, ZoneMapCondition,
};
use serde_json::json;
use std::collections::HashMap;

// ── ZoneMapCondition::might_match 六条件 ──────────────────────────────

fn range(min: i64, max: i64) -> (serde_json::Value, serde_json::Value) {
    (json!(min), json!(max))
}

#[test]
fn zone_map_gt_gte_boundaries() {
    let (min, max) = range(10, 20);
    // > 20：max 不大于 v → 不可能命中 → false
    assert!(!ZoneMapCondition::Gt(json!(20)).might_match(&min, &max));
    // > 19：max=20 > 19 → 可能
    assert!(ZoneMapCondition::Gt(json!(19)).might_match(&min, &max));
    // >= 20：max >= v → 可能（边界含）
    assert!(ZoneMapCondition::Gte(json!(20)).might_match(&min, &max));
    // >= 21：max=20 < 21 → false
    assert!(!ZoneMapCondition::Gte(json!(21)).might_match(&min, &max));
}

#[test]
fn zone_map_lt_lte_between_eq() {
    let (min, max) = range(10, 20);
    assert!(!ZoneMapCondition::Lt(json!(10)).might_match(&min, &max), "min=10 不 < 10");
    assert!(ZoneMapCondition::Lt(json!(11)).might_match(&min, &max));
    assert!(ZoneMapCondition::Lte(json!(10)).might_match(&min, &max), "min=10 <= 10 含边界");
    assert!(!ZoneMapCondition::Lte(json!(9)).might_match(&min, &max));

    // Between 含两端
    assert!(ZoneMapCondition::Between(json!(10), json!(20)).might_match(&min, &max));
    assert!(ZoneMapCondition::Between(json!(15), json!(16)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Between(json!(21), json!(30)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Between(json!(1), json!(9)).might_match(&min, &max));

    // Eq：min <= v <= max 才可能
    assert!(ZoneMapCondition::Eq(json!(15)).might_match(&min, &max));
    assert!(ZoneMapCondition::Eq(json!(10)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Eq(json!(21)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Eq(json!(9)).might_match(&min, &max));
}

/// i64 精确比较契约：>2^53 的整数不走 f64（精度保留）
#[test]
fn zone_map_i64_precision_beyond_f53() {
    let big = 9_007_199_254_740_993i64; // 2^53 + 1
    let (min, max) = range(big, big + 2);
    // i64 路径：min=2^53+1 严格小于 v=2^53+3
    assert!(ZoneMapCondition::Lt(json!(big + 3)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Gt(json!(big + 2)).might_match(&min, &max));
}

/// 字符串比较与跨类型的非对称语义（源码 might_match 逐分支钉死）
#[test]
fn zone_map_string_and_cross_type() {
    let (min, max) = (json!("apple"), json!("cherry"));
    assert!(ZoneMapCondition::Gt(json!("banana")).might_match(&min, &max));
    assert!(!ZoneMapCondition::Gt(json!("cherry")).might_match(&min, &max));
    assert!(ZoneMapCondition::Lt(json!("banana")).might_match(&min, &max));

    // 跨类型（字符串 range × 数字条件）：compare_values 回 Equal。
    // 语义非对称（产品现状，防误改）：
    //   Gt/Lt 要求严格 Greater/Less → Equal 判 false（激进裁剪！）
    //   Gte/Lte 只排除 Less/Greater → Equal 判 true（保守放行）
    assert!(!ZoneMapCondition::Gt(json!(1)).might_match(&min, &max));
    assert!(!ZoneMapCondition::Lt(json!(1)).might_match(&min, &max));
    assert!(ZoneMapCondition::Gte(json!(1)).might_match(&min, &max));
    assert!(ZoneMapCondition::Lte(json!(1)).might_match(&min, &max));
    // Between/Eq 双条件取与：Equal 两侧都成立 → 保守 true
    assert!(ZoneMapCondition::Eq(json!(1)).might_match(&min, &max));
    assert!(ZoneMapCondition::Between(json!(1), json!(2)).might_match(&min, &max));
}

// ── RegionMeta 状态机 ────────────────────────────────────────────────

#[test]
fn region_meta_defaults_and_capacity_floor() {
    let m = RegionMeta::new(7);
    assert_eq!(m.region_id, 7);
    assert_eq!(m.state, RegionState::Active);
    assert_eq!(m.capacity, 65_536, "DEFAULT_REGION_CAPACITY");
    assert_eq!(m.stripe_size, 64, "DEFAULT_STRIPE_SIZE");

    // stripe_size=0 → 抬到 1（除零防线）
    let m2 = RegionMeta::with_capacity(1, 10, 0);
    assert_eq!(m2.stripe_size, 1);
    assert_eq!(m2.stripe_for_record(5), 5);
}

#[test]
fn should_seal_boundary_and_states() {
    let mut m = RegionMeta::with_capacity(1, 3, 2);
    assert!(!m.should_seal(), "0 < 3");
    assert!(!m.record_write(10), "第 1 条：1 < 3 不封");
    assert!(!m.record_write(10), "第 2 条：2 < 3 不封");
    assert!(m.record_write(10), "第 3 条达到容量 → 触发封印");
    assert_eq!(m.record_count, 3);
    assert_eq!(m.total_bytes, 30);
    assert_eq!(m.avg_value_size, 10);
    // Sealing 状态下不再触发
    m.state = RegionState::Sealing;
    assert!(!m.should_seal(), "非 Active 不封印");
}

#[test]
fn dead_ratio_and_needs_gc_matrix() {
    let mut m = RegionMeta::new(1);
    assert_eq!(m.dead_ratio(), 0.0, "record_count=0 → 0.0");

    m.record_count = 10;
    m.record_dead();
    m.record_dead();
    assert!((m.dead_ratio() - 0.2).abs() < 1e-12);
    assert!(!m.needs_gc(), "Active 永不 GC（即便死亡率高）");

    m.record_count = 4;
    m.dead_count = 2;
    assert!((m.dead_ratio() - 0.5).abs() < 1e-12);
    assert!(
        !m.needs_gc(),
        "恰在阈值 {GC_DEAD_RATIO_THRESHOLD} 不触发（严格大于）"
    );

    m.dead_count = 3;
    m.state = RegionState::Sealed;
    assert!(m.needs_gc(), "Sealed + 死亡率 0.75 > 0.5");
}

/// Debug 实现非空（StripeStats 摘要化、RegionMeta 含 bloom 字段数）
#[test]
fn debug_impls_summary_form() {
    let mut ss = StripeStats {
        stripe_id: 3,
        record_count: 9,
        field_min: HashMap::new(),
        field_max: HashMap::new(),
        field_null_count: HashMap::new(),
    };
    ss.field_min.insert("age".into(), json!(1));
    let d = format!("{ss:?}");
    assert!(d.contains("stripe_id: 3") && d.contains("field_min_count: 1"));

    let mut m = RegionMeta::new(2);
    m.bloom_filters.insert("age", "1", 8);
    let d = format!("{m:?}");
    assert!(d.contains("bloom_filter_fields: 1"), "RegionMeta Debug: {d}");
}

/// RegionMeta serde 往返（bloom_filters 带 #[serde(default)] 兼容旧档）
#[test]
fn region_meta_serde_roundtrip_and_default_bloom() {
    let mut m = RegionMeta::with_capacity(4, 100, 8);
    m.record_write(20);
    let text = serde_json::to_string(&m).expect("serialize");
    let back: RegionMeta = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(back.region_id, 4);
    assert_eq!(back.record_count, 1);
    assert_eq!(back.avg_value_size, 20);

    // 旧档缺 bloom_filters 字段 → default 补齐
    let legacy = r#"{"region_id":9,"state":"Active","record_count":0,"capacity":65536,
        "stripe_size":64,"stripe_stats":[],"dead_count":0,"avg_value_size":0,"total_bytes":0}"#;
    let old: RegionMeta = serde_json::from_str(legacy).expect("旧档兼容");
    assert_eq!(old.bloom_filters.fields().len(), 0);
}

// ── From<RegionMeta> for SealedRegionMeta（跨 stripe 合并） ───────────

#[test]
fn sealed_region_meta_merges_field_ranges_across_stripes() {
    use crate::region::RegionMeta as LocalMeta;

    let mut m = LocalMeta::new(11);
    let mut s1 = StripeStats {
        stripe_id: 0,
        record_count: 2,
        field_min: HashMap::new(),
        field_max: HashMap::new(),
        field_null_count: HashMap::new(),
    };
    s1.field_min.insert("age".into(), json!(10));
    s1.field_max.insert("age".into(), json!(20));
    // 非 Number 字段：转换时跳过（min_f64 = None）
    s1.field_min.insert("city".into(), json!("ankara"));

    let mut s2 = StripeStats {
        stripe_id: 1,
        record_count: 2,
        field_min: HashMap::new(),
        field_max: HashMap::new(),
        field_null_count: HashMap::new(),
    };
    s2.field_min.insert("age".into(), json!(5));
    s2.field_max.insert("age".into(), json!(30));
    m.stripe_stats = vec![s1, s2];

    let sealed: pks_common::storage_backend::SealedRegionMeta = m.into();
    assert_eq!(sealed.region_id, 11);
    let (min, max) = sealed.field_ranges.get("age").expect("age 范围");
    assert_eq!(*min, Some(5.0), "跨 stripe 取最小");
    assert_eq!(*max, Some(30.0), "跨 stripe 取最大");
    // 非 Number 字段：产品现状是入表但值为 (None, None)（min/max 均取不到 f64）
    let city = sealed.field_ranges.get("city").expect("city 仍入表");
    assert_eq!(*city, (None, None), "非 Number 字段的 range 为空值对");
}
