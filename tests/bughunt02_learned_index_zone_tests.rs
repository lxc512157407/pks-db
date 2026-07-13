//! ROUND-BugHunt-02: learned_index / zone_map 边界/异常驱动 bug 猎杀

use pks_db::storage::learned_index::{QueryLearner, QueryType};
use pks_db::storage::zone_map::ZoneMap;

// Try to import ColumnValue - may need different path
use pks_db::storage::columnar_store::ColumnValue;

// ========================================================================
// ZoneMap 边界测试
// ========================================================================

#[test]
fn bughunt02_zonemap_may_contain_null() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 1,
        distinct_count: 5,
    };
    // null_count > 0 且 value 是 null → true
    assert!(zm.may_contain(&ColumnValue::Null));
}

#[test]
fn bughunt02_zonemap_may_contain_within_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 0,
        distinct_count: 5,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(10)), "min 边界");
    assert!(zm.may_contain(&ColumnValue::Int64(15)), "中点");
    assert!(zm.may_contain(&ColumnValue::Int64(20)), "max 边界");
    assert!(!zm.may_contain(&ColumnValue::Int64(9)), "低于 min");
    assert!(!zm.may_contain(&ColumnValue::Int64(21)), "高于 max");
}

#[test]
fn bughunt02_zonemap_overlaps_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(20),
        null_count: 0,
        distinct_count: 5,
    };
    // 完全包含
    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(25)));
    // 部分重叠（左侧）
    assert!(zm.overlaps_range(&ColumnValue::Int64(5), &ColumnValue::Int64(15)));
    // 部分重叠（右侧）
    assert!(zm.overlaps_range(&ColumnValue::Int64(15), &ColumnValue::Int64(25)));
    // 完全在范围内
    assert!(zm.overlaps_range(&ColumnValue::Int64(12), &ColumnValue::Int64(18)));
    // 不重叠（全低）
    assert!(!zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(5)));
    // 不重叠（全高）
    assert!(!zm.overlaps_range(&ColumnValue::Int64(25), &ColumnValue::Int64(30)));
}

#[test]
fn bughunt02_zonemap_string_type_fallback() {
    let zm = ZoneMap {
        min: ColumnValue::String("apple".to_string()),
        max: ColumnValue::String("zebra".to_string()),
        null_count: 0,
        distinct_count: 5,
    };
    // 字符串类型不支持的比较，保守返回 true
    assert!(zm.may_contain(&ColumnValue::String("banana".to_string())));
}

// ========================================================================
// QueryLearner 边界测试
// ========================================================================

#[test]
fn bughunt02_learner_empty_recommend() {
    let learner = QueryLearner::new();
    let recs = learner.recommend(1);
    assert!(recs.is_empty(), "空 learner 应无推荐");
}

#[test]
fn bughunt02_learn_and_recommend_point_lookup_low_selectivity() {
    let mut learner = QueryLearner::new();
    // 学习高频低选择性点查
    for _ in 0..10 {
        learner.learn("users", "id", QueryType::PointLookup, 0.05);
    }
    let recs = learner.recommend(5);
    assert!(!recs.is_empty(), "高频查询应有推荐");
    let rec = &recs[0];
    assert_eq!(rec.table, "users");
    assert_eq!(rec.field, "id");
    // 低选择性点查 → FieldIndex
    assert!(rec.priority >= 90, "低选择性点查优先级应高");
}

#[test]
fn bughunt02_learn_and_recommend_point_lookup_high_selectivity() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("users", "status", QueryType::PointLookup, 0.5);
    }
    let recs = learner.recommend(5);
    assert!(!recs.is_empty());
    // 高选择性点查 → BloomFilter
    let rec = &recs[0];
    assert!(rec.priority < 90, "高选择性点查优先级应低于低选择性");
}

#[test]
fn bughunt02_learner_min_queries_filter() {
    let mut learner = QueryLearner::new();
    learner.learn("t", "f", QueryType::PointLookup, 0.1);
    let recs = learner.recommend(10); // 需要 >= 10 次查询
    assert!(recs.is_empty(), "查询次数不足 min_queries 应无推荐");
}

#[test]
fn bughunt02_learner_selectivity_ema() {
    let mut learner = QueryLearner::new();
    // 初始 selectivity = 0.5（默认）
    learner.learn("t", "f", QueryType::PointLookup, 0.0);
    // EMA: 0.5 * 0.8 + 0.0 * 0.2 = 0.4
    learner.learn("t", "f", QueryType::PointLookup, 0.0);
    // EMA: 0.4 * 0.8 + 0.0 * 0.2 = 0.32
    learner.learn("t", "f", QueryType::PointLookup, 0.0);
    // EMA: 0.32 * 0.8 + 0.0 * 0.2 = 0.256

    let features = learner.get_features();
    assert_eq!(features.len(), 1);
    let f = features[0];
    assert!(
        f.selectivity < 0.3,
        "EMA 应趋近于 0，实际: {}",
        f.selectivity
    );
    assert_eq!(f.query_count, 3);
}

#[test]
fn bughunt02_learner_multiple_fields_isolated() {
    let mut learner = QueryLearner::new();
    for _ in 0..5 {
        learner.learn("t", "field_a", QueryType::PointLookup, 0.1);
    }
    for _ in 0..5 {
        learner.learn("t", "field_b", QueryType::RangeScan, 0.3);
    }
    let recs = learner.recommend(3);
    assert_eq!(recs.len(), 2, "应有两个字段的推荐");
    // 验证两个字段都被推荐
    let has_a = recs.iter().any(|r| r.field == "field_a");
    let has_b = recs.iter().any(|r| r.field == "field_b");
    assert!(has_a && has_b);
}

#[test]
fn bughunt02_learner_recommend_sorted_by_priority() {
    let mut learner = QueryLearner::new();
    for _ in 0..5 {
        learner.learn("t", "low_pri", QueryType::FullScan, 0.8); // priority ~40
    }
    for _ in 0..5 {
        learner.learn("t", "high_pri", QueryType::VectorSearch, 0.1); // priority ~95
    }
    let recs = learner.recommend(3);
    assert!(recs.len() >= 2);
    // 按优先级降序
    assert!(
        recs[0].priority >= recs[1].priority,
        "推荐应按优先级降序排列"
    );
}
