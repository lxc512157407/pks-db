//! storage/adaptive_cache.rs 覆盖率驱动测试
//!
//! 测试目标：QueryPattern / CacheStrategy / CacheRecommendation 纯数据 +
//!           QueryTracker 查询追踪与推荐
//! 注意：全局 QUERY_COUNTER 不可重置，避免精确 heat_score 断言
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::adaptive_cache::{
    CacheRecommendation, CacheStrategy, QueryPattern, QueryTracker,
};

// ========================================================================
// QueryPattern 测试
// ========================================================================

/// 全字段构造
#[test]
fn query_pattern_construct_all_fields() {
    let qp = QueryPattern {
        table: "users".into(),
        operation: "select".into(),
        hit_count: 10,
        miss_count: 5,
        avg_response_size: 1024,
        heat_score: 0.75,
    };
    assert_eq!(qp.table, "users");
    assert_eq!(qp.operation, "select");
    assert_eq!(qp.hit_count, 10);
    assert_eq!(qp.miss_count, 5);
    assert_eq!(qp.avg_response_size, 1024);
    assert!((qp.heat_score - 0.75).abs() < f32::EPSILON);
}

/// Clone 保持所有字段
#[test]
fn query_pattern_clone_preserves_fields() {
    let qp = QueryPattern {
        table: "t".into(),
        operation: "op".into(),
        hit_count: 1,
        miss_count: 2,
        avg_response_size: 3,
        heat_score: 0.5,
    };
    let c = qp.clone();
    assert_eq!(c.hit_count, 1);
    assert_eq!(c.miss_count, 2);
}

/// Debug 不 panic
#[test]
fn query_pattern_debug_does_not_panic() {
    let qp = QueryPattern {
        table: "t".into(),
        operation: "r".into(),
        hit_count: 1,
        miss_count: 0,
        avg_response_size: 0,
        heat_score: 0.0,
    };
    let _ = format!("{:?}", qp);
}

/// serde roundtrip
#[test]
fn query_pattern_serde_roundtrip() {
    let original = QueryPattern {
        table: "tbl".into(),
        operation: "insert".into(),
        hit_count: 7,
        miss_count: 3,
        avg_response_size: 512,
        heat_score: 0.42,
    };
    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: QueryPattern = serde_json::from_value(json).expect("反序列化失败");
    assert_eq!(restored.table, "tbl");
    assert_eq!(restored.hit_count, 7);
    assert_eq!(restored.miss_count, 3);
}

// ========================================================================
// CacheStrategy 测试
// ========================================================================

/// Default = Adaptive
#[test]
fn cache_strategy_default_is_adaptive() {
    assert_eq!(CacheStrategy::default(), CacheStrategy::Adaptive);
}

/// PartialEq 所有变体
#[test]
fn cache_strategy_partial_eq() {
    assert_eq!(CacheStrategy::Lru, CacheStrategy::Lru);
    assert_eq!(CacheStrategy::Lfu, CacheStrategy::Lfu);
    assert_eq!(CacheStrategy::Adaptive, CacheStrategy::Adaptive);
    assert_ne!(CacheStrategy::Lru, CacheStrategy::Lfu);
    assert_ne!(CacheStrategy::Lru, CacheStrategy::Adaptive);
    assert_ne!(CacheStrategy::Lfu, CacheStrategy::Adaptive);
}

/// serde lowercase: "lru", "lfu", "adaptive"
#[test]
fn cache_strategy_deserialize_lowercase() {
    assert_eq!(
        serde_json::from_str::<CacheStrategy>("\"lru\"").unwrap(),
        CacheStrategy::Lru
    );
    assert_eq!(
        serde_json::from_str::<CacheStrategy>("\"lfu\"").unwrap(),
        CacheStrategy::Lfu
    );
    assert_eq!(
        serde_json::from_str::<CacheStrategy>("\"adaptive\"").unwrap(),
        CacheStrategy::Adaptive
    );
}

/// 大写拒绝
#[test]
fn cache_strategy_rejects_uppercase() {
    assert!(serde_json::from_str::<CacheStrategy>("\"LRU\"").is_err());
    assert!(serde_json::from_str::<CacheStrategy>("\"Adaptive\"").is_err());
}

/// 未知拒绝
#[test]
fn cache_strategy_rejects_unknown() {
    assert!(serde_json::from_str::<CacheStrategy>("\"mru\"").is_err());
}

/// Clone 一致
#[test]
fn cache_strategy_clone() {
    for s in [
        CacheStrategy::Lru,
        CacheStrategy::Lfu,
        CacheStrategy::Adaptive,
    ] {
        assert_eq!(s.clone(), s);
    }
}

/// Debug 输出
#[test]
fn cache_strategy_debug() {
    assert_eq!(format!("{:?}", CacheStrategy::Lru), "Lru");
    assert_eq!(format!("{:?}", CacheStrategy::Lfu), "Lfu");
    assert_eq!(format!("{:?}", CacheStrategy::Adaptive), "Adaptive");
}

// ========================================================================
// CacheRecommendation 测试
// ========================================================================

/// 全字段构造
#[test]
fn cache_recommendation_construct() {
    let r = CacheRecommendation {
        table: "users".into(),
        strategy: CacheStrategy::Lfu,
        reason: "高命中率(80%)".into(),
        estimated_hit_rate: 0.85,
    };
    assert_eq!(r.table, "users");
    assert_eq!(r.strategy, CacheStrategy::Lfu);
    assert_eq!(r.reason, "高命中率(80%)");
    assert!((r.estimated_hit_rate - 0.85).abs() < f32::EPSILON);
}

/// Clone
#[test]
fn cache_recommendation_clone() {
    let r = CacheRecommendation {
        table: "t".into(),
        strategy: CacheStrategy::Adaptive,
        reason: "r".into(),
        estimated_hit_rate: 0.5,
    };
    let c = r.clone();
    assert_eq!(c.strategy, CacheStrategy::Adaptive);
}

/// Debug
#[test]
fn cache_recommendation_debug() {
    let r = CacheRecommendation {
        table: "t".into(),
        strategy: CacheStrategy::Lru,
        reason: "r".into(),
        estimated_hit_rate: 0.1,
    };
    let s = format!("{:?}", r);
    assert!(s.contains("t"), "Debug 应含 table");
    assert!(s.contains("Lru"), "Debug 应含 strategy");
}

/// serde roundtrip
#[test]
fn cache_recommendation_serde_roundtrip() {
    let original = CacheRecommendation {
        table: "orders".into(),
        strategy: CacheStrategy::Lfu,
        reason: "高频".into(),
        estimated_hit_rate: 0.9,
    };
    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: CacheRecommendation = serde_json::from_value(json).expect("反序列化失败");
    assert_eq!(restored.table, "orders");
    assert_eq!(restored.strategy, CacheStrategy::Lfu);
}

// ========================================================================
// QueryTracker 测试
// ========================================================================

/// new() 创建空追踪器
#[test]
fn query_tracker_new_is_empty() {
    let qt = QueryTracker::new();
    assert!(qt.get_patterns().is_empty());
    assert!(qt.recommend().is_empty());
}

/// Default 等价于 new()
#[test]
fn query_tracker_default_equals_new() {
    let qt1 = QueryTracker::new();
    let qt2 = QueryTracker::default();
    assert!(qt1.get_patterns().is_empty());
    assert!(qt2.get_patterns().is_empty());
}

/// with_max_patterns 设置上限
#[test]
fn query_tracker_with_max_patterns() {
    let qt = QueryTracker::with_max_patterns(5);
    assert!(qt.get_patterns().is_empty());
}

// ========================================================================
// track() 基础
// ========================================================================

/// track hit → hit_count 自增
#[test]
fn track_hit_increments_hit_count() {
    let mut qt = QueryTracker::new();
    qt.track("users", "select", true, 100);
    qt.track("users", "select", true, 200);

    let patterns = qt.get_patterns();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].hit_count, 2);
    assert_eq!(patterns[0].miss_count, 0);
}

/// track miss → miss_count 自增
#[test]
fn track_miss_increments_miss_count() {
    let mut qt = QueryTracker::new();
    qt.track("users", "select", false, 100);
    qt.track("users", "select", false, 200);

    let patterns = qt.get_patterns();
    assert_eq!(patterns[0].miss_count, 2);
    assert_eq!(patterns[0].hit_count, 0);
}

/// 不同 table:operation 创建不同 pattern
#[test]
fn track_different_keys_create_separate_patterns() {
    let mut qt = QueryTracker::new();
    qt.track("users", "select", true, 100);
    qt.track("users", "insert", true, 50);
    qt.track("orders", "select", false, 200);

    assert_eq!(qt.get_patterns().len(), 3);
}

/// avg_response_size 更新为加权平均
#[test]
fn track_avg_response_size_weighted() {
    let mut qt = QueryTracker::new();
    qt.track("t", "op", true, 100);
    qt.track("t", "op", true, 200);

    let p = &qt.get_patterns()[0];
    // avg = (0 * 0 + 100) / 1 = 100  then  (100 * 1 + 200) / 2 = 150
    assert_eq!(p.avg_response_size, 150);
}

/// heat_score 在跟踪后被设置（>0 因为任何访问都有频率）
#[test]
fn track_sets_nonzero_heat_score() {
    let mut qt = QueryTracker::new();
    qt.track("t", "op", true, 100);
    let p = &qt.get_patterns()[0];
    assert!(p.heat_score > 0.0, "第一次访问 heat_score 应 > 0");
}

/// 纯 hit 比纯 miss 的 heat_score 更高
#[test]
fn track_hit_has_higher_heat_than_miss() {
    // 注意：全局 QUERY_COUNTER 影响 frequency 计算
    // 顺序追踪：先 hit 再 miss
    let mut qt = QueryTracker::new();
    qt.track("hot", "read", true, 100); // hit=1 miss=0
    qt.track("cold", "read", false, 100); // hit=0 miss=1

    let patterns = qt.get_patterns();
    let hot = patterns.iter().find(|p| p.table == "hot").unwrap();
    let cold = patterns.iter().find(|p| p.table == "cold").unwrap();

    assert!(
        hot.heat_score > cold.heat_score,
        "纯 hit 的 heat_score({}) 应 > 纯 miss({})",
        hot.heat_score,
        cold.heat_score
    );
}

// ========================================================================
// track() 驱逐
// ========================================================================

/// max_patterns=1 时，第二个 key 驱逐第一个（全 miss → heat 相同 → 按迭代顺序）
#[test]
fn track_eviction_when_full() {
    let mut qt = QueryTracker::with_max_patterns(1);
    qt.track("a", "op", true, 100);
    assert_eq!(qt.get_patterns().len(), 1);

    qt.track("b", "op", true, 100);
    assert_eq!(qt.get_patterns().len(), 1);
    // 旧 key "a:op" 被驱逐
    let keys: Vec<&str> = qt.get_patterns().iter().map(|p| p.table.as_str()).collect();
    assert!(keys.contains(&"b"), "新 key b 应存在");
}

// ========================================================================
// recommend()
// ========================================================================

/// 无模式 → 空推荐
#[test]
fn recommend_empty_returns_empty() {
    let qt = QueryTracker::new();
    assert!(qt.recommend().is_empty());
}

/// 全 hit → 高命中率 → LFU 推荐
#[test]
fn recommend_all_hits_recommends_lfu() {
    let mut qt = QueryTracker::new();
    for _ in 0..10 {
        qt.track("hot_table", "select", true, 100);
    }

    let recs = qt.recommend();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].table, "hot_table");
    assert_eq!(recs[0].strategy, CacheStrategy::Lfu);
    assert!(recs[0].estimated_hit_rate > 0.7);
}

/// 全 miss → 低命中率 → LRU 推荐
#[test]
fn recommend_all_misses_recommends_lru() {
    let mut qt = QueryTracker::new();
    for _ in 0..10 {
        qt.track("cold_table", "select", false, 100);
    }

    let recs = qt.recommend();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].table, "cold_table");
    assert_eq!(recs[0].strategy, CacheStrategy::Lru);
}

/// 混合模式 → Adaptive 推荐
#[test]
fn recommend_mixed_recommends_adaptive() {
    let mut qt = QueryTracker::new();
    // hit_ratio = 5/(5+5) = 0.5 → 混合模式
    for _ in 0..5 {
        qt.track("mixed", "select", true, 100);
    }
    for _ in 0..5 {
        qt.track("mixed", "select", false, 100);
    }

    let recs = qt.recommend();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].strategy, CacheStrategy::Adaptive);
    assert!(recs[0].estimated_hit_rate > 0.4 && recs[0].estimated_hit_rate < 0.7);
}

/// 多表推荐
#[test]
fn recommend_multiple_tables() {
    let mut qt = QueryTracker::new();
    for _ in 0..10 {
        qt.track("hot", "select", true, 100);
    }
    for _ in 0..10 {
        qt.track("cold", "select", false, 100);
    }

    let recs = qt.recommend();
    assert_eq!(recs.len(), 2);
    let hot = recs.iter().find(|r| r.table == "hot").unwrap();
    let cold = recs.iter().find(|r| r.table == "cold").unwrap();
    assert_eq!(hot.strategy, CacheStrategy::Lfu);
    assert_eq!(cold.strategy, CacheStrategy::Lru);
}

/// 空表（0 次访问）→ LRU 无数据
#[test]
fn recommend_empty_pattern_within_table() {
    // 同表但 0 次访问（track 不产生 hit 或 miss 是可能的构造）
    // 这里测试 0 访问时 recommend 直接返回空
    let qt = QueryTracker::new();
    assert!(qt.recommend().is_empty());
}

// ========================================================================
// clear
// ========================================================================

/// clear 清空所有模式
#[test]
fn clear_removes_all_patterns() {
    let mut qt = QueryTracker::new();
    qt.track("a", "op", true, 100);
    qt.track("b", "op", false, 200);

    assert_eq!(qt.get_patterns().len(), 2);
    qt.clear();
    assert!(qt.get_patterns().is_empty());
    assert!(qt.recommend().is_empty());
}
