use super::*;
use crate::storage::pks_backend::SealedRegionMeta;

#[test]
fn dsqp_filters_to_filter_group_extracts_range() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), serde_json::json!({"$gt": 25}));
    let group = dsqp_filters_to_filter_group(&filters).expect("应提取出条件");
    assert_eq!(group.conditions.len(), 1);
    assert!(group.conditions[0].is_range());
}

#[test]
fn dsqp_filters_to_filter_group_extracts_equality() {
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), serde_json::json!("Alice"));
    let group = dsqp_filters_to_filter_group(&filters).expect("应提取出条件");
    assert_eq!(group.conditions.len(), 1);
    assert!(group.conditions[0].is_equality());
}

#[test]
fn dsqp_filters_to_filter_group_returns_none_for_unsupported() {
    let mut filters = HashMap::new();
    filters.insert("data".to_string(), serde_json::json!([1, 2, 3]));
    assert!(dsqp_filters_to_filter_group(&filters).is_none());
}

#[test]
fn build_region_filter_context_maps_field_ranges() {
    let mut field_ranges = HashMap::new();
    field_ranges.insert("age".to_string(), (Some(10.0), Some(50.0)));
    let sealed = vec![SealedRegionMeta {
        region_id: 0,
        field_ranges,
    }];
    let ctx = build_region_filter_context(&sealed);
    assert_eq!(ctx.num_blocks, 1);
    let zm = ctx.block_metas[0]
        .zone_maps
        .get("age")
        .expect("age zone map 应存在");
    assert!((zm.min.as_f64().unwrap_or(f64::NAN) - 10.0).abs() < f64::EPSILON);
    assert!((zm.max.as_f64().unwrap_or(f64::NAN) - 50.0).abs() < f64::EPSILON);
}

/// 端到端：sealed regions + DSQP 过滤 → FilterOptimizer 裁剪
#[test]
fn end_to_end_dsqp_filter_prunes_regions() {
    // 两个 region: age ∈ [10,30] 和 age ∈ [40,60]
    let mut r0 = HashMap::new();
    r0.insert("age".to_string(), (Some(10.0), Some(30.0)));
    let mut r1 = HashMap::new();
    r1.insert("age".to_string(), (Some(40.0), Some(60.0)));
    let sealed = vec![
        SealedRegionMeta {
            region_id: 0,
            field_ranges: r0,
        },
        SealedRegionMeta {
            region_id: 5,
            field_ranges: r1,
        },
    ];

    let ctx = build_region_filter_context(&sealed);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), serde_json::json!({"$gt": 35}));
    let group = dsqp_filters_to_filter_group(&filters).expect("应提取出范围条件");

    let mut optimizer = crate::storage::filter_optimizer::FilterOptimizer::new();
    let (candidates, stats) = optimizer.filter(&group, &ctx);
    assert_eq!(stats.total_blocks, 2);
    // age>35 应裁剪掉 region 0 (age<=30)，只保留 region 5
    assert_eq!(candidates.len(), 1);
    // 候选索引 1 对应 sealed[1].region_id = 5
    assert_eq!(sealed[candidates[0]].region_id, 5);
}
