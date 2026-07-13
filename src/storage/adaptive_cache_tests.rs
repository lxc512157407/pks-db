//! adaptive_cache 模块测试
//!
//! 测试自适应缓存策略的核心功能：
//! - 查询模式追踪
//! - 缓存策略推荐
//! - 热度计算
//! - 模式驱逐

use super::adaptive_cache::*;
use serde_json;

#[test]
fn test_query_pattern_creation() {
    let pattern = QueryPattern {
        table: "users".to_string(),
        operation: "select".to_string(),
        hit_count: 100,
        miss_count: 20,
        avg_response_size: 1024,
        heat_score: 0.8,
    };

    assert_eq!(pattern.table, "users");
    assert_eq!(pattern.operation, "select");
    assert_eq!(pattern.hit_count, 100);
    assert_eq!(pattern.miss_count, 20);
    assert_eq!(pattern.avg_response_size, 1024);
    assert_eq!(pattern.heat_score, 0.8);
}

#[test]
fn test_query_pattern_serialization() {
    let pattern = QueryPattern {
        table: "products".to_string(),
        operation: "insert".to_string(),
        hit_count: 50,
        miss_count: 10,
        avg_response_size: 512,
        heat_score: 0.6,
    };

    let json = serde_json::to_string(&pattern).unwrap();
    let deserialized: QueryPattern = serde_json::from_str(&json).unwrap();

    assert_eq!(deserialized.table, pattern.table);
    assert_eq!(deserialized.operation, pattern.operation);
    assert_eq!(deserialized.hit_count, pattern.hit_count);
}

#[test]
fn test_cache_strategy_default() {
    let strategy = CacheStrategy::default();
    assert_eq!(strategy, CacheStrategy::Adaptive);
}

#[test]
fn test_cache_strategy_serialization() {
    let strategies = vec![
        CacheStrategy::Lru,
        CacheStrategy::Lfu,
        CacheStrategy::Adaptive,
    ];

    for strategy in strategies {
        let json = serde_json::to_string(&strategy).unwrap();
        let deserialized: CacheStrategy = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, strategy);
    }
}

#[test]
fn test_cache_recommendation_creation() {
    let recommendation = CacheRecommendation {
        table: "orders".to_string(),
        strategy: CacheStrategy::Lfu,
        reason: "高频访问模式".to_string(),
        estimated_hit_rate: 0.85,
    };

    assert_eq!(recommendation.table, "orders");
    assert_eq!(recommendation.strategy, CacheStrategy::Lfu);
    assert_eq!(recommendation.reason, "高频访问模式");
    assert_eq!(recommendation.estimated_hit_rate, 0.85);
}

#[test]
fn test_query_tracker_default() {
    let tracker = QueryTracker::default();
    assert_eq!(tracker.get_patterns().len(), 0);
}

#[test]
fn test_query_tracker_new() {
    let tracker = QueryTracker::new();
    assert_eq!(tracker.get_patterns().len(), 0);
}

#[test]
fn test_query_tracker_with_max_patterns() {
    let tracker = QueryTracker::with_max_patterns(100);
    assert_eq!(tracker.get_patterns().len(), 0);
    // 注意：max_patterns 是内部状态，无法直接访问测试
}

#[test]
fn test_query_tracker_track_hit() {
    let mut tracker = QueryTracker::new();

    tracker.track("users", "select", true, 1024);
    tracker.track("users", "select", true, 2048);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 1);

    let pattern = &patterns[0];
    assert_eq!(pattern.table, "users");
    assert_eq!(pattern.operation, "select");
    assert_eq!(pattern.hit_count, 2);
    assert_eq!(pattern.miss_count, 0);
}

#[test]
fn test_query_tracker_track_miss() {
    let mut tracker = QueryTracker::new();

    tracker.track("products", "insert", false, 512);
    tracker.track("products", "insert", false, 512);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 1);

    let pattern = &patterns[0];
    assert_eq!(pattern.hit_count, 0);
    assert_eq!(pattern.miss_count, 2);
}

#[test]
fn test_query_tracker_mixed_operations() {
    let mut tracker = QueryTracker::new();

    tracker.track("orders", "select", true, 1024);
    tracker.track("orders", "select", false, 1024);
    tracker.track("orders", "insert", false, 512);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 2); // "orders:select" 和 "orders:insert"
}

#[test]
fn test_query_tracker_avg_response_size() {
    let mut tracker = QueryTracker::new();

    tracker.track("users", "select", true, 1000);
    tracker.track("users", "select", true, 2000);

    let patterns = tracker.get_patterns();
    let pattern = &patterns[0];

    // (1000 + 2000) / 2 = 1500
    assert_eq!(pattern.avg_response_size, 1500);
}

#[test]
fn test_query_tracker_heat_score_calculation() {
    let mut tracker = QueryTracker::new();

    // 记录多次命中以增加热度
    for _ in 0..10 {
        tracker.track("hot_table", "select", true, 1024);
    }

    let patterns = tracker.get_patterns();
    let hot_pattern = patterns.iter().find(|p| p.table == "hot_table").unwrap();

    // 热度分数应该在合理范围内
    assert!(hot_pattern.heat_score >= 0.0);
    assert!(hot_pattern.heat_score <= 1.0);
}

#[test]
fn test_query_tracker_pattern_eviction() {
    let tracker = QueryTracker::with_max_patterns(5);

    // 添加超过 max_patterns 的模式
    for i in 0..10 {
        tracker.track(&format!("table_{}", i), "select", true, 1024);
    }

    let patterns = tracker.get_patterns();
    // 由于有驱逐机制，模式数量应该不超过 max_patterns
    assert!(patterns.len() <= 5);
}

#[test]
fn test_query_tracker_recommend_empty() {
    let tracker = QueryTracker::new();
    let recommendations = tracker.recommend();

    assert_eq!(recommendations.len(), 0);
}

#[test]
fn test_query_tracker_recommend_high_hit_rate() {
    let mut tracker = QueryTracker::new();

    // 高命中率模式
    for _ in 0..100 {
        tracker.track("hot_table", "select", true, 1024);
    }
    for _ in 0..10 {
        tracker.track("hot_table", "select", false, 1024);
    }

    let recommendations = tracker.recommend();
    assert_eq!(recommendations.len(), 1);

    let rec = &recommendations[0];
    assert_eq!(rec.table, "hot_table");
    // 高命中率应该推荐 LFU
    assert_eq!(rec.strategy, CacheStrategy::Lfu);
    assert!(rec.estimated_hit_rate > 0.7);
}

#[test]
fn test_query_tracker_recommend_low_hit_rate() {
    let mut tracker = QueryTracker::new();

    // 低命中率模式
    for _ in 0..10 {
        tracker.track("cold_table", "select", true, 1024);
    }
    for _ in 0..100 {
        tracker.track("cold_table", "select", false, 1024);
    }

    let recommendations = tracker.recommend();
    assert_eq!(recommendations.len(), 1);

    let rec = &recommendations[0];
    // 低命中率应该推荐 LRU
    assert_eq!(rec.strategy, CacheStrategy::Lru);
    assert!(rec.estimated_hit_rate < 0.5);
}

#[test]
fn test_query_tracker_recommend_mixed_pattern() {
    let mut tracker = QueryTracker::new();

    // 混合模式
    for _ in 0..50 {
        tracker.track("mixed_table", "select", true, 1024);
    }
    for _ in 0..50 {
        tracker.track("mixed_table", "select", false, 1024);
    }

    let recommendations = tracker.recommend();
    assert_eq!(recommendations.len(), 1);

    let rec = &recommendations[0];
    // 中等命中率应该推荐 Adaptive
    assert_eq!(rec.strategy, CacheStrategy::Adaptive);
}

#[test]
fn test_query_tracker_recommend_multiple_tables() {
    let mut tracker = QueryTracker::new();

    // 热表
    for _ in 0..100 {
        tracker.track("hot", "select", true, 1024);
    }

    // 冷表
    for _ in 0..10 {
        tracker.track("cold", "select", true, 1024);
    }
    for _ in 0..100 {
        tracker.track("cold", "select", false, 1024);
    }

    let recommendations = tracker.recommend();
    assert_eq!(recommendations.len(), 2);

    // 验证每个表的推荐
    let hot_rec = recommendations.iter().find(|r| r.table == "hot").unwrap();
    let cold_rec = recommendations.iter().find(|r| r.table == "cold").unwrap();

    assert_eq!(hot_rec.strategy, CacheStrategy::Lfu);
    assert_eq!(cold_rec.strategy, CacheStrategy::Lru);
}

#[test]
fn test_query_tracker_clear() {
    let mut tracker = QueryTracker::new();

    tracker.track("users", "select", true, 1024);
    tracker.track("products", "insert", false, 512);

    assert_eq!(tracker.get_patterns().len(), 2);

    tracker.clear();
    assert_eq!(tracker.get_patterns().len(), 0);
}

#[test]
fn test_query_tracker_zero_ttl_handling() {
    let mut tracker = QueryTracker::new();

    // 测试零大小的响应处理
    tracker.track("test", "select", true, 0);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].avg_response_size, 0);
}

#[test]
fn test_query_tracker_large_response_size() {
    let mut tracker = QueryTracker::new();

    // 测试大响应大小处理
    let large_size = u64::MAX / 2;
    tracker.track("test", "select", true, large_size);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 1);
    // 应该能够处理大数值而不溢出
    assert!(patterns[0].avg_response_size > 0);
}

#[test]
fn test_query_tracker_multiple_operations_same_table() {
    let mut tracker = QueryTracker::new();

    tracker.track("users", "select", true, 1024);
    tracker.track("users", "insert", false, 512);
    tracker.track("users", "update", true, 256);

    let patterns = tracker.get_patterns();
    assert_eq!(patterns.len(), 3);

    // 验证每个操作都有独立的追踪
    let select_pattern = patterns.iter().find(|p| p.operation == "select").unwrap();
    let insert_pattern = patterns.iter().find(|p| p.operation == "insert").unwrap();
    let update_pattern = patterns.iter().find(|p| p.operation == "update").unwrap();

    assert_eq!(select_pattern.hit_count, 1);
    assert_eq!(insert_pattern.miss_count, 1);
    assert_eq!(update_pattern.hit_count, 1);
}

#[test]
fn test_query_tracker_recommendation_reason_content() {
    let mut tracker = QueryTracker::new();

    // 创建高命中率模式
    for _ in 0..100 {
        tracker.track("test", "select", true, 1024);
    }

    let recommendations = tracker.recommend();
    let reason = &recommendations[0].reason;

    // 验证推荐原因包含有意义的信息
    assert!(!reason.is_empty());
    assert!(reason.contains('%') || reason.contains("命中率"));
}

#[test]
fn test_cache_strategy_equality() {
    assert_eq!(CacheStrategy::Lru, CacheStrategy::Lru);
    assert_eq!(CacheStrategy::Lfu, CacheStrategy::Lfu);
    assert_eq!(CacheStrategy::Adaptive, CacheStrategy::Adaptive);

    assert_ne!(CacheStrategy::Lru, CacheStrategy::Lfu);
    assert_ne!(CacheStrategy::Lfu, CacheStrategy::Adaptive);
}
