use pks_db::storage::learned_index::{AdaptiveRouter, IndexType, QueryLearner, QueryRoute, QueryType};

#[test]
fn test_learn_point_lookup() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "id", QueryType::PointLookup, 0.01);
    learner.learn("users", "id", QueryType::PointLookup, 0.01);

    let features = learner.get_features();
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].query_count, 2);
}

#[test]
fn test_recommend_field_index() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("users", "email", QueryType::PointLookup, 0.01);
    }

    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::FieldIndex);
    assert!(recs[0].estimated_speedup > 5.0);
}

#[test]
fn test_recommend_zone_map() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("orders", "amount", QueryType::RangeScan, 0.3);
    }

    let recs = learner.recommend(5);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].index_type, IndexType::ZoneMap);
}

#[test]
fn test_recommend_vector() {
    let mut learner = QueryLearner::new();
    for _ in 0..5 {
        learner.learn("docs", "embedding", QueryType::VectorSearch, 0.01);
    }

    let recs = learner.recommend(3);
    assert_eq!(recs[0].index_type, IndexType::HnswVector);
}

#[test]
fn test_min_queries_filter() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "name", QueryType::PointLookup, 0.1);

    let recs = learner.recommend(10);
    assert!(recs.is_empty());
}

#[test]
fn test_selectivity_update() {
    let mut learner = QueryLearner::new();
    learner.learn("t", "f", QueryType::PointLookup, 0.1);
    learner.learn("t", "f", QueryType::PointLookup, 0.5);
    learner.learn("t", "f", QueryType::PointLookup, 0.9);

    let features = learner.get_features();
    assert!(features[0].selectivity > 0.3);
}

#[test]
fn test_priority_ordering() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("t1", "f1", QueryType::PointLookup, 0.01);
    }
    for _ in 0..10 {
        learner.learn("t2", "f2", QueryType::FullScan, 0.5);
    }

    let recs = learner.recommend(5);
    assert!(recs[0].priority >= recs[1].priority);
}

#[test]
fn test_empty_learner() {
    let learner = QueryLearner::new();
    assert!(learner.recommend(1).is_empty());
    assert!(learner.get_features().is_empty());
}

#[test]
fn test_recommend_text_search() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("articles", "content", QueryType::TextSearch, 0.05);
    }

    let recs = learner.recommend(5);
    assert_eq!(recs[0].index_type, IndexType::Bm25Text);
}

#[test]
fn test_adaptive_router_cold_query() {
    let router = AdaptiveRouter::new();
    let route = router.choose_route("users", "id", &QueryType::PointLookup, false, false, false);
    assert_eq!(route, QueryRoute::PointLookup);
}

#[test]
fn test_adaptive_router_hot_field() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..10 {
        router.record_query("users", "email", QueryType::PointLookup, 0.01);
    }
    let route = router.choose_route("users", "email", &QueryType::PointLookup, false, false, false);
    assert_eq!(route, QueryRoute::PointLookup);
}

#[test]
fn test_adaptive_router_filtered_scan() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..10 {
        router.record_query("users", "age", QueryType::FullScan, 0.3);
    }
    let route = router.choose_route("users", "age", &QueryType::FullScan, true, false, false);
    assert_eq!(route, QueryRoute::FilteredScan);
}

#[test]
fn test_adaptive_router_hybrid_search() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..10 {
        router.record_query("docs", "content", QueryType::VectorSearch, 0.01);
    }
    let route = router.choose_route("docs", "content", &QueryType::VectorSearch, false, true, true);
    assert_eq!(route, QueryRoute::HybridSearch);
}

#[test]
fn test_hot_fields_ranking() {
    let mut router = AdaptiveRouter::new();
    for _ in 0..100 {
        router.record_query("users", "email", QueryType::PointLookup, 0.01);
    }
    for _ in 0..10 {
        router.record_query("users", "name", QueryType::PointLookup, 0.1);
    }
    let hot = router.hot_fields(5);
    assert_eq!(hot[0].0, "users:email");
    assert_eq!(hot[0].1, 100);
}
