//! learned_index.rs + learned_index_helpers.rs 覆盖率测试
//!
//! 覆盖：IndexType/QueryType/QueryFeature/IndexRecommendation/QueryRoute 类型 +
//! QueryLearner 全 5 公开方法 + AdaptiveRouter 全 8 公开方法

use crate::storage::learned_index::{
    AdaptiveRouter, IndexRecommendation, IndexType, QueryFeature, QueryLearner, QueryRoute,
    QueryType,
};

// ==================== IndexType ====================

#[test]
fn index_type_serde_roundtrip_all_variants() {
    let variants = [
        IndexType::FieldIndex,
        IndexType::BloomFilter,
        IndexType::ZoneMap,
        IndexType::HnswVector,
        IndexType::Bm25Text,
        IndexType::Composite,
    ];
    for v in &variants {
        let json = serde_json::to_string(v).expect("序列化失败");
        let back: IndexType = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(&back, v, "{:?} 往返失败", v);
    }
}

#[test]
fn index_type_partial_eq() {
    assert_eq!(IndexType::FieldIndex, IndexType::FieldIndex);
    assert_ne!(IndexType::FieldIndex, IndexType::BloomFilter);
}

#[test]
fn index_type_clone_independent() {
    let a = IndexType::HnswVector;
    let b = a.clone();
    assert_eq!(a, b);
}

// ==================== QueryType ====================

#[test]
fn query_type_serde_roundtrip_all_variants() {
    let variants = [
        QueryType::PointLookup,
        QueryType::RangeScan,
        QueryType::FullScan,
        QueryType::VectorSearch,
        QueryType::TextSearch,
    ];
    for v in &variants {
        let json = serde_json::to_string(v).expect("序列化失败");
        let back: QueryType = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(&back, v, "{:?} 往返失败", v);
    }
}

#[test]
fn query_type_partial_eq() {
    assert_eq!(QueryType::PointLookup, QueryType::PointLookup);
    assert_ne!(QueryType::PointLookup, QueryType::RangeScan);
}

// ==================== QueryRoute ====================

#[test]
fn query_route_partial_eq() {
    assert_eq!(QueryRoute::PointLookup, QueryRoute::PointLookup);
    assert_ne!(QueryRoute::PointLookup, QueryRoute::RangeScan);
    assert_ne!(QueryRoute::VectorSearch, QueryRoute::HybridSearch);
    assert_ne!(QueryRoute::FullScan, QueryRoute::FilteredScan);
}

// ==================== QueryFeature ====================

#[test]
fn query_feature_serde_roundtrip() {
    let qf = QueryFeature {
        table: "users".to_string(),
        field: "age".to_string(),
        query_count: 42,
        query_type: QueryType::RangeScan,
        selectivity: 0.15,
    };
    let json = serde_json::to_string(&qf).expect("序列化失败");
    let back: QueryFeature = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(back.table, "users");
    assert_eq!(back.field, "age");
    assert_eq!(back.query_count, 42);
    assert_eq!(back.query_type, QueryType::RangeScan);
    assert!((back.selectivity - 0.15).abs() < f32::EPSILON);
}

// ==================== IndexRecommendation ====================

#[test]
fn index_recommendation_serde_roundtrip() {
    let rec = IndexRecommendation {
        table: "users".to_string(),
        field: "id".to_string(),
        index_type: IndexType::FieldIndex,
        reason: "高频点查".to_string(),
        estimated_speedup: 10.0,
        priority: 90,
    };
    let json = serde_json::to_string(&rec).expect("序列化失败");
    let back: IndexRecommendation = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(back.table, "users");
    assert_eq!(back.field, "id");
    assert_eq!(back.index_type, IndexType::FieldIndex);
    assert_eq!(back.reason, "高频点查");
    assert!((back.estimated_speedup - 10.0).abs() < f32::EPSILON);
    assert_eq!(back.priority, 90);
}

// ==================== QueryLearner ====================

#[test]
fn query_learner_new_is_empty() {
    let learner = QueryLearner::new();
    let features = learner.get_features();
    assert!(features.is_empty());
}

#[test]
fn query_learner_default_equals_new() {
    let a = QueryLearner::default();
    let b = QueryLearner::new();
    assert_eq!(a.get_features().len(), b.get_features().len());
}

#[test]
fn learn_first_query_creates_entry() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "age", QueryType::RangeScan, 0.1);
    let features = learner.get_features();
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].table, "users");
    assert_eq!(features[0].field, "age");
    assert_eq!(features[0].query_count, 1);
}

#[test]
fn learn_increments_query_count() {
    let mut learner = QueryLearner::new();
    for _ in 0..5 {
        learner.learn("users", "age", QueryType::PointLookup, 0.05);
    }
    let features = learner.get_features();
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].query_count, 5);
}

#[test]
fn learn_ema_selectivity_updates() {
    // 首次：selectivity = 0.5*0.8 + 0.1*0.2 = 0.42
    // 二次：selectivity = 0.42*0.8 + 0.1*0.2 = 0.356
    let mut learner = QueryLearner::new();
    learner.learn("t", "f", QueryType::PointLookup, 0.1);
    let s1 = learner.get_features()[0].selectivity;
    assert!((s1 - 0.42).abs() < 0.001, "首次 EMA 应为 0.42，实际 {}", s1);

    learner.learn("t", "f", QueryType::PointLookup, 0.1);
    let s2 = learner.get_features()[0].selectivity;
    assert!(
        (s2 - 0.356).abs() < 0.001,
        "二次 EMA 应为 0.356，实际 {}",
        s2
    );
}

#[test]
fn learn_multiple_tables_independent() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "id", QueryType::PointLookup, 0.01);
    learner.learn("orders", "price", QueryType::RangeScan, 0.3);
    let features = learner.get_features();
    assert_eq!(features.len(), 2);
}

#[test]
fn learn_multiple_fields_same_table() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "id", QueryType::PointLookup, 0.01);
    learner.learn("users", "name", QueryType::TextSearch, 0.5);
    let features = learner.get_features();
    assert_eq!(features.len(), 2);
}

#[test]
fn recommend_empty_returns_empty() {
    let learner = QueryLearner::new();
    assert!(learner.recommend(0).is_empty());
}

#[test]
fn recommend_below_min_queries_returns_empty() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "id", QueryType::PointLookup, 0.05);
    // query_count=1 < min_queries=5
    assert!(learner.recommend(5).is_empty());
}

#[test]
fn recommend_point_lookup_low_selectivity() {
    // selectivity < 0.1 → FieldIndex, speedup 10.0, priority 90
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("users", "id", QueryType::PointLookup, 0.05);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::FieldIndex);
    assert!((recs[0].estimated_speedup - 10.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 90);
}

#[test]
fn recommend_point_lookup_high_selectivity() {
    // selectivity >= 0.1 → BloomFilter, speedup 3.0, priority 60
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("users", "email", QueryType::PointLookup, 0.5);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::BloomFilter);
    assert!((recs[0].estimated_speedup - 3.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 60);
}

#[test]
fn recommend_range_scan() {
    // RangeScan → ZoneMap, speedup 5.0, priority 70
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("orders", "price", QueryType::RangeScan, 0.2);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::ZoneMap);
    assert!((recs[0].estimated_speedup - 5.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 70);
}

#[test]
fn recommend_full_scan_low_selectivity() {
    // FullScan + selectivity < 0.3 → FieldIndex 8.0/80
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("logs", "level", QueryType::FullScan, 0.1);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::FieldIndex);
    assert!((recs[0].estimated_speedup - 8.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 80);
}

#[test]
fn recommend_full_scan_high_selectivity() {
    // FullScan + selectivity >= 0.3 → ZoneMap 2.0/40
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("logs", "message", QueryType::FullScan, 0.5);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::ZoneMap);
    assert!((recs[0].estimated_speedup - 2.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 40);
}

#[test]
fn recommend_vector_search() {
    // VectorSearch → HnswVector 20.0/95
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("docs", "embedding", QueryType::VectorSearch, 0.01);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::HnswVector);
    assert!((recs[0].estimated_speedup - 20.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 95);
}

#[test]
fn recommend_text_search() {
    // TextSearch → Bm25Text 15.0/85
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("articles", "content", QueryType::TextSearch, 0.2);
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::Bm25Text);
    assert!((recs[0].estimated_speedup - 15.0).abs() < f32::EPSILON);
    assert_eq!(recs[0].priority, 85);
}

#[test]
fn recommend_sorted_by_priority_desc() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("t", "a", QueryType::VectorSearch, 0.01); // priority 95
        learner.learn("t", "b", QueryType::PointLookup, 0.05); // priority 90
        learner.learn("t", "c", QueryType::RangeScan, 0.2); // priority 70
    }
    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 3);
    assert!(recs[0].priority >= recs[1].priority, "未按优先级降序排列");
    assert!(recs[1].priority >= recs[2].priority, "未按优先级降序排列");
}

#[test]
fn recommend_reason_contains_field_info() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("users", "age", QueryType::RangeScan, 0.2);
    }
    let recs = learner.recommend(5);
    assert!(recs[0].reason.contains("age"));
    assert!(recs[0].reason.contains("range scan"));
}

#[test]
fn get_features_after_learn() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "id", QueryType::PointLookup, 0.01);
    learner.learn("users", "age", QueryType::RangeScan, 0.3);
    let features = learner.get_features();
    // 两个不同字段 → 两个 feature
    assert_eq!(features.len(), 2);
}

// ==================== AdaptiveRouter ====================

#[test]
fn adaptive_router_new_has_zero_hot_fields() {
    let router = AdaptiveRouter::new();
    assert!(router.hot_fields(10).is_empty());
}

#[test]
fn adaptive_router_default_equals_new() {
    let a = AdaptiveRouter::default();
    let b = AdaptiveRouter::new();
    assert_eq!(a.hot_fields(10).len(), b.hot_fields(10).len());
}

#[test]
fn record_query_increments_hot_count() {
    let mut router = AdaptiveRouter::new();
    router.record_query("users", "id", QueryType::PointLookup, 0.01);
    router.record_query("users", "id", QueryType::PointLookup, 0.01);
    let hot = router.hot_fields(10);
    assert_eq!(hot.len(), 1);
    assert_eq!(hot[0].0, "users:id");
    assert_eq!(hot[0].1, 2);
}

#[test]
fn record_query_multiple_fields() {
    let mut router = AdaptiveRouter::new();
    router.record_query("users", "id", QueryType::PointLookup, 0.01);
    router.record_query("users", "age", QueryType::RangeScan, 0.2);
    router.record_query("orders", "price", QueryType::RangeScan, 0.3);
    assert_eq!(router.hot_fields(10).len(), 3);
}

#[test]
fn choose_route_cold_point_lookup() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("users", "id", &QueryType::PointLookup, false, false, false);
    assert_eq!(route, QueryRoute::PointLookup);
}

#[test]
fn choose_route_cold_range_scan() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("users", "age", &QueryType::RangeScan, false, false, false);
    assert_eq!(route, QueryRoute::RangeScan);
}

#[test]
fn choose_route_cold_full_scan_no_filter() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("logs", "msg", &QueryType::FullScan, false, false, false);
    assert_eq!(route, QueryRoute::FullScan);
}

#[test]
fn choose_route_cold_full_scan_with_filter() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("logs", "msg", &QueryType::FullScan, true, false, false);
    assert_eq!(route, QueryRoute::FilteredScan);
}

#[test]
fn choose_route_cold_vector_search() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("docs", "emb", &QueryType::VectorSearch, false, false, false);
    assert_eq!(route, QueryRoute::VectorSearch);
}

#[test]
fn choose_route_cold_text_search() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route(
        "articles",
        "content",
        &QueryType::TextSearch,
        false,
        false,
        false,
    );
    assert_eq!(route, QueryRoute::TextSearch);
}

#[test]
fn choose_route_hot_vector_with_text() {
    // >=5 queries on the field → hot path: VectorSearch + has_text → HybridSearch
    let mut router = AdaptiveRouter::new();
    for _ in 0..5 {
        router.record_query("docs", "emb", QueryType::VectorSearch, 0.01);
    }
    let route = router.choose_route("docs", "emb", &QueryType::VectorSearch, false, false, true);
    assert_eq!(route, QueryRoute::HybridSearch);
}

#[test]
fn choose_route_hot_vector_without_text() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..5 {
        router.record_query("docs", "emb", QueryType::VectorSearch, 0.01);
    }
    let route = router.choose_route("docs", "emb", &QueryType::VectorSearch, false, false, false);
    assert_eq!(route, QueryRoute::VectorSearch);
}

#[test]
fn choose_route_hot_full_scan_with_filter() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..5 {
        router.record_query("logs", "msg", QueryType::FullScan, 0.5);
    }
    let route = router.choose_route("logs", "msg", &QueryType::FullScan, true, false, false);
    assert_eq!(route, QueryRoute::FilteredScan);
}

#[test]
fn choose_route_hot_full_scan_no_filter() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..5 {
        router.record_query("logs", "msg", QueryType::FullScan, 0.5);
    }
    let route = router.choose_route("logs", "msg", &QueryType::FullScan, false, false, false);
    assert_eq!(route, QueryRoute::FullScan);
}

#[test]
fn auto_recommendations_uses_threshold() {
    let mut router = AdaptiveRouter::new();
    // default threshold = 20
    router.record_query("users", "id", QueryType::PointLookup, 0.01);
    assert!(router.auto_recommendations().is_empty()); // 1 < 20

    router.set_auto_optimize_threshold(0);
    assert!(!router.auto_recommendations().is_empty()); // 1 >= 0
}

#[test]
fn hot_fields_sorted_by_count_desc() {
    let mut router = AdaptiveRouter::new();
    // 记录不同热度的字段
    for _ in 0..3 {
        router.record_query("t", "a", QueryType::PointLookup, 0.01);
    }
    for _ in 0..5 {
        router.record_query("t", "b", QueryType::RangeScan, 0.2);
    }
    for _ in 0..1 {
        router.record_query("t", "c", QueryType::TextSearch, 0.3);
    }
    let hot = router.hot_fields(10);
    assert_eq!(hot.len(), 3);
    // 验证按计数降序排列
    let expected = [("t:b", 5u64), ("t:a", 3), ("t:c", 1)];
    for (i, (key, count)) in expected.iter().enumerate() {
        assert_eq!(&hot[i].0, key, "索引 {} 的 key 不匹配", i);
        assert_eq!(hot[i].1, *count, "索引 {} 的 count 不匹配", i);
    }
}

#[test]
fn hot_fields_truncates_to_top_n() {
    let mut router = AdaptiveRouter::new();
    for i in 0..5 {
        let field = format!("f{}", i);
        for _ in 0..(i + 1) {
            router.record_query("t", &field, QueryType::PointLookup, 0.01);
        }
    }
    let hot = router.hot_fields(2);
    assert_eq!(hot.len(), 2);
}

#[test]
fn hot_fields_top_n_zero_returns_empty() {
    let mut router = AdaptiveRouter::new();
    router.record_query("t", "f", QueryType::PointLookup, 0.01);
    assert!(router.hot_fields(0).is_empty());
}

#[test]
fn set_auto_optimize_threshold_changes_value() {
    let mut router = AdaptiveRouter::new();
    router.set_auto_optimize_threshold(100);
    for _ in 0..50 {
        router.record_query("t", "f", QueryType::PointLookup, 0.01);
    }
    assert!(router.auto_recommendations().is_empty()); // 50 < 100
    router.set_auto_optimize_threshold(30);
    assert!(!router.auto_recommendations().is_empty()); // 50 >= 30
}

#[test]
fn learner_returns_inner_reference() {
    let router = AdaptiveRouter::new();
    let learner = router.learner();
    assert!(learner.get_features().is_empty());
}

#[test]
fn learner_reflects_recorded_queries() {
    let mut router = AdaptiveRouter::new();
    router.record_query("users", "id", QueryType::PointLookup, 0.01);
    let learner = router.learner();
    assert_eq!(learner.get_features().len(), 1);
}
