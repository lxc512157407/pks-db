//! field_query.rs 专项覆盖测试
//!
//! 覆盖目标：zone_map_candidates + for_each_value_in_regions
//!
//! 注意：may_match_field 对未知字段返回 true（保守策略：无 zone 信息 → 可能匹配）。
//! 因此 zone_map_candidates 对未建立 zone map 的字段会返回所有 region ID。

use pks_db::storage::bitcask::engine::PksEngine;
use std::collections::HashSet;

// ─── zone_map_candidates ───

#[test]
fn zone_map_candidates_returns_hashset_type() {
    // 验证返回类型正确（HashSet<u16>）
    let engine = PksEngine::open_memory().unwrap();
    let candidates: HashSet<u16> = engine.zone_map_candidates("price", 100.0);
    // 未知字段 → 保守匹配 → 返回所有 region id
    let _ = candidates;
}

#[test]
fn zone_map_candidates_unknown_field_returns_all_regions() {
    // may_match_field 对未知字段返回 true（保守策略）
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();
    engine.insert("test", b"key1", b"val1").unwrap();
    let candidates = engine.zone_map_candidates("nonexistent_field", 1.0);
    // 应返回非空（所有 region 都保守匹配）
    assert!(
        !candidates.is_empty(),
        "未知字段应保守匹配所有 region，实际 {candidates:?}"
    );
}

#[test]
fn zone_map_candidates_consistent_across_calls() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();
    engine.insert("test", b"k1", b"v1").unwrap();
    let c1 = engine.zone_map_candidates("field", 5.0);
    let c2 = engine.zone_map_candidates("field", 5.0);
    assert_eq!(c1, c2, "相同参数应返回一致结果");
}

// ─── for_each_value_in_regions ───

#[test]
fn for_each_value_in_regions_empty_candidates() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();
    engine.insert("test", b"k1", b"v1").unwrap();

    let candidates = HashSet::new();
    let mut count = 0;
    let result = engine.for_each_value_in_regions("test", &candidates, |_v| {
        count += 1;
    });
    assert!(result.is_ok(), "空候选集应成功");
    assert_eq!(count, 0, "空候选集不应调用回调");
}

#[test]
fn for_each_value_in_regions_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().unwrap();
    let mut candidates = HashSet::new();
    candidates.insert(0u16);
    let result = engine.for_each_value_in_regions("nonexistent", &candidates, |_| {});
    assert!(result.is_err(), "不存在的命名空间应返回错误");
}

#[test]
fn for_each_value_in_regions_with_nonexistent_region_id() {
    // 候选 region id 不存在 → 过滤后无 offset → 不调用回调
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();
    engine.insert("test", b"k1", b"v1").unwrap();

    let mut candidates = HashSet::new();
    candidates.insert(999u16); // 不存在的 region id
    let mut count = 0;
    let result = engine.for_each_value_in_regions("test", &candidates, |_v| {
        count += 1;
    });
    assert!(result.is_ok());
    assert_eq!(count, 0, "不匹配的 region id 不应调用回调");
}
