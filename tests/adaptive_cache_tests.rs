//! 自适应缓存推荐集成测试（从 src/storage/adaptive_cache.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - QueryTracker 基本统计（hit/miss 计数）
//! - heat_score 在频繁命中场景下为正
//! - 高命中率推荐 LFU
//! - 低命中率推荐 LRU
//! - 多表分别生成推荐
//! - CacheStrategy 默认值为 Adaptive
//! - 空追踪器无推荐
//! - QueryPattern 序列化包含字段

use pks_db::storage::adaptive_cache::{CacheStrategy, QueryPattern, QueryTracker};

/// 单表 hit+miss 各一次时，统计应准确
#[test]
fn adaptive_cache_query_tracker_counts_hits_and_misses() {
    let mut tracker = QueryTracker::new();
    tracker.track("users", "select", true, 100);
    tracker.track("users", "select", false, 200);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].hit_count, 1);
    assert_eq!(patterns[0].miss_count, 1);
}

/// 频繁命中时 heat_score 应大于 0
#[test]
fn adaptive_cache_heat_score_positive_on_hot_path() {
    let mut tracker = QueryTracker::new();
    for _ in 0..10 {
        tracker.track("hot_table", "select", true, 50);
    }
    let patterns = tracker.get_patterns();
    assert!(patterns[0].heat_score > 0.0);
}

/// 命中率 > 70% 且平均热度高时应推荐 LFU
#[test]
fn adaptive_cache_recommend_lfu_for_high_hit_rate() {
    let mut tracker = QueryTracker::new();
    for _ in 0..9 {
        tracker.track("hot", "select", true, 50);
    }
    tracker.track("hot", "select", false, 50);

    let recs = tracker.recommend();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].strategy, CacheStrategy::Lfu);
}

/// 命中率 < 30% 时应推荐 LRU
#[test]
fn adaptive_cache_recommend_lru_for_low_hit_rate() {
    let mut tracker = QueryTracker::new();
    for _ in 0..9 {
        tracker.track("cold", "select", false, 50);
    }
    tracker.track("cold", "select", true, 50);

    let recs = tracker.recommend();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].strategy, CacheStrategy::Lru);
}

/// 不同表应分别生成各自的推荐
#[test]
fn adaptive_cache_multiple_tables_yield_separate_recommendations() {
    let mut tracker = QueryTracker::new();
    tracker.track("t1", "select", true, 50);
    tracker.track("t2", "select", false, 100);

    let recs = tracker.recommend();
    assert_eq!(recs.len(), 2);
}

/// CacheStrategy 默认应为 Adaptive
#[test]
fn adaptive_cache_strategy_default_is_adaptive() {
    assert_eq!(CacheStrategy::default(), CacheStrategy::Adaptive);
}

/// 空的 QueryTracker 应返回空推荐列表
#[test]
fn adaptive_cache_empty_tracker_has_no_recommendations() {
    let tracker = QueryTracker::new();
    assert!(tracker.recommend().is_empty());
}

/// QueryPattern 序列化结果应包含 table 与 operation 字段
#[test]
fn adaptive_cache_pattern_serialize_contains_fields() {
    let pattern = QueryPattern {
        table: "users".into(),
        operation: "select".into(),
        hit_count: 10,
        miss_count: 5,
        avg_response_size: 100,
        heat_score: 0.8,
    };
    let json_str = serde_json::to_string(&pattern).unwrap();
    assert!(json_str.contains("users"));
    assert!(json_str.contains("select"));
}

/// 容量满时应淘汰堆索引中记录的最冷模式，而不是每次全表扫描。
#[test]
fn adaptive_cache_evicts_coldest_when_capacity_is_full() {
    // Arrange
    let mut tracker = QueryTracker::with_max_patterns(2);
    for _ in 0..5 {
        tracker.track("hot", "select", true, 10);
    }
    tracker.track("cold", "select", false, 10);

    // Act
    tracker.track("new", "select", true, 10);

    // Assert
    let keys: Vec<String> = tracker
        .get_patterns()
        .into_iter()
        .map(|p| format!("{}:{}", p.table, p.operation))
        .collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&"hot:select".to_string()));
    assert!(keys.contains(&"new:select".to_string()));
    assert!(!keys.contains(&"cold:select".to_string()));
}
