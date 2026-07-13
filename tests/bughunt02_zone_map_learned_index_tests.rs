//! ZoneMap + LearnedIndex 边界/异常驱动测试 — ROUND-BugHunt-02
//!
//! 目标：验证 ZoneMap 的 may_contain/overlaps_range 边界，
//! 以及 QueryLearner 的 EMA/recommend 逻辑。

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::learned_index::{IndexType, QueryLearner, QueryType};
use pks_db::storage::zone_map::ZoneMap;

// ────────────────────── ZoneMap: may_contain ──────────────────────

/// may_contain 数值在范围内返回 true
#[test]
fn zone_map_may_contain_in_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(50)));
    assert!(zm.may_contain(&ColumnValue::Int64(10)), "min 边界应命中");
    assert!(zm.may_contain(&ColumnValue::Int64(100)), "max 边界应命中");
}

/// may_contain 数值不在范围内返回 false
#[test]
fn zone_map_may_contain_out_of_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    assert!(
        !zm.may_contain(&ColumnValue::Int64(9)),
        "低于 min 应返回 false"
    );
    assert!(
        !zm.may_contain(&ColumnValue::Int64(101)),
        "高于 max 应返回 false"
    );
}

/// may_contain Float64 类型
#[test]
fn zone_map_may_contain_float64() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(1.5),
        max: ColumnValue::Float64(3.5),
        null_count: 0,
        distinct_count: 3,
    };
    assert!(zm.may_contain(&ColumnValue::Float64(2.5)));
    assert!(!zm.may_contain(&ColumnValue::Float64(4.0)));
}

/// may_contain Int64 与 Float64 混合比较
#[test]
fn zone_map_may_contain_mixed_numeric() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    // Int64 的 as_f64 应能转换
    assert!(zm.may_contain(&ColumnValue::Float64(50.0)));
    assert!(!zm.may_contain(&ColumnValue::Float64(150.0)));
}

/// may_contain null 值——有 null_count 时返回 true
#[test]
fn zone_map_may_contain_null_with_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 5,
        distinct_count: 91,
    };
    assert!(
        zm.may_contain(&ColumnValue::Null),
        "有 null 时 Null 值应返回 true"
    );
}

/// may_contain null 值——无 null_count 时返回 false
#[test]
fn zone_map_may_contain_null_without_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    // null_count == 0 时，value.is_null() 为 true 但 null_count > 0 为 false
    // 所以不进入 null 分支，继续检查 as_f64() → Null 的 as_f64 返回 None → 保守返回 true
    let result = zm.may_contain(&ColumnValue::Null);
    assert!(result, "无 null 时 Null 值保守返回 true（无法数值比较）");
}

/// may_contain String 类型保守返回 true
#[test]
fn zone_map_may_contain_string_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    assert!(
        zm.may_contain(&ColumnValue::String("hello".to_string())),
        "String 类型保守返回 true"
    );
}

/// may_contain Bool 类型保守返回 true
#[test]
fn zone_map_may_contain_bool_conservative_true() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 91,
    };
    assert!(
        zm.may_contain(&ColumnValue::Bool(true)),
        "Bool 类型保守返回 true"
    );
}

/// may_contain i64 极端值
#[test]
fn zone_map_may_contain_extreme_i64() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(i64::MIN),
        max: ColumnValue::Int64(i64::MAX),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(0)));
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MIN)));
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MAX)));
}

// ────────────────────── ZoneMap: overlaps_range ──────────────────────

/// overlaps_range 正常交集
#[test]
fn zone_map_overlaps_normal() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(50),
        max: ColumnValue::Int64(150),
        null_count: 0,
        distinct_count: 101,
    };
    assert!(zm.overlaps_range(&ColumnValue::Int64(100), &ColumnValue::Int64(200)));
    assert!(zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(60)));
}

/// overlaps_range 无交集
#[test]
fn zone_map_overlaps_no_overlap() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 101,
    };
    assert!(
        !zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(99)),
        "查询范围完全在 zone 之下"
    );
    assert!(
        !zm.overlaps_range(&ColumnValue::Int64(201), &ColumnValue::Int64(300)),
        "查询范围完全在 zone 之上"
    );
}

/// overlaps_range 精确边界接触
#[test]
fn zone_map_overlaps_boundary_touch() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 101,
    };
    // zone [100,200] 与 [200,300] 在 200 点接触
    assert!(
        zm.overlaps_range(&ColumnValue::Int64(200), &ColumnValue::Int64(300)),
        "边界 200 接触应有交集"
    );
    // zone [100,200] 与 [0,100] 在 100 点接触
    assert!(
        zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(100)),
        "边界 100 接触应有交集"
    );
}

/// overlaps_range 查询范围完全包含 zone
#[test]
fn zone_map_overlaps_query_contains_zone() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 101,
    };
    assert!(zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(300)));
}

/// overlaps_range zone 完全包含查询范围
#[test]
fn zone_map_overlaps_zone_contains_query() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(1000),
        null_count: 0,
        distinct_count: 1001,
    };
    assert!(zm.overlaps_range(&ColumnValue::Int64(400), &ColumnValue::Int64(600)));
}

/// overlaps_range 非数值类型保守返回 true
#[test]
fn zone_map_overlaps_non_numeric_conservative() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 101,
    };
    assert!(zm.overlaps_range(
        &ColumnValue::String("a".to_string()),
        &ColumnValue::String("z".to_string())
    ));
}

// ────────────────────── QueryLearner ──────────────────────

/// learn 后 feature 出现在 get_features
#[test]
fn learner_learn_creates_feature() {
    let mut learner = QueryLearner::new();
    learner.learn("users", "name", QueryType::PointLookup, 0.05);

    let features = learner.get_features();
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].table, "users");
    assert_eq!(features[0].field, "name");
    assert_eq!(features[0].query_count, 1);
}

/// 多次 learn 同一字段递增 query_count
#[test]
fn learner_repeated_learn_increments_count() {
    let mut learner = QueryLearner::new();
    for _ in 0..5 {
        learner.learn("t", "f", QueryType::PointLookup, 0.1);
    }
    let features = learner.get_features();
    assert_eq!(features[0].query_count, 5);
}

/// EMA 更新选择性
#[test]
fn learner_ema_updates_selectivity() {
    let mut learner = QueryLearner::new();
    // 初始 selectivity = 0.5（or_insert 默认值）
    // 每次 learn: selectivity = selectivity * 0.8 + new * 0.2
    learner.learn("t", "f", QueryType::PointLookup, 1.0);
    // 第一次：0.5*0.8 + 1.0*0.2 = 0.6
    let s1 = learner.get_features()[0].selectivity;
    learner.learn("t", "f", QueryType::PointLookup, 1.0);
    // 第二次：0.6*0.8 + 1.0*0.2 = 0.68
    let s2 = learner.get_features()[0].selectivity;
    assert!(s2 > s1, "EMA 向 1.0 收敛应递增: {} -> {}", s1, s2);
}

/// recommend 按 priority 降序排列
#[test]
fn learner_recommend_sorted_by_priority() {
    let mut learner = QueryLearner::new();
    // VectorSearch priority=95, PointLookup(low sel) priority=90, TextSearch priority=85
    for _ in 0..10 {
        learner.learn("t1", "vec", QueryType::VectorSearch, 0.5);
        learner.learn("t2", "pk", QueryType::PointLookup, 0.05);
        learner.learn("t3", "text", QueryType::TextSearch, 0.5);
    }
    let recs = learner.recommend(5);
    assert!(!recs.is_empty());
    // 检查降序
    for i in 1..recs.len() {
        assert!(
            recs[i - 1].priority >= recs[i].priority,
            "推荐应按优先级降序：{} >= {}",
            recs[i - 1].priority,
            recs[i].priority
        );
    }
}

/// recommend min_queries 过滤低频字段
#[test]
fn learner_recommend_filters_low_query_count() {
    let mut learner = QueryLearner::new();
    learner.learn("t", "rare", QueryType::PointLookup, 0.1); // 只查 1 次
    for _ in 0..20 {
        learner.learn("t", "freq", QueryType::PointLookup, 0.1); // 查 20 次
    }
    let recs = learner.recommend(10);
    assert_eq!(recs.len(), 1, "只应推荐 freq 字段");
    assert_eq!(recs[0].field, "freq");
}

/// recommend 不同 query_type 推荐不同 index_type
#[test]
fn learner_recommend_correct_index_type() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("t", "low_sel", QueryType::PointLookup, 0.05); // FieldIndex
        learner.learn("t", "high_sel", QueryType::PointLookup, 0.5); // BloomFilter
        learner.learn("t", "range", QueryType::RangeScan, 0.3); // ZoneMap
        learner.learn("t", "vec", QueryType::VectorSearch, 0.5); // HnswVector
        learner.learn("t", "text", QueryType::TextSearch, 0.5); // Bm25Text
    }
    let recs = learner.recommend(5);
    let by_field: std::collections::HashMap<_, _> = recs
        .iter()
        .map(|r| (r.field.as_str(), &r.index_type))
        .collect();

    assert_eq!(by_field.get("low_sel"), Some(&&IndexType::FieldIndex));
    assert_eq!(by_field.get("high_sel"), Some(&&IndexType::BloomFilter));
    assert_eq!(by_field.get("range"), Some(&&IndexType::ZoneMap));
    assert_eq!(by_field.get("vec"), Some(&&IndexType::HnswVector));
    assert_eq!(by_field.get("text"), Some(&&IndexType::Bm25Text));
}

/// recommend 空 learner 返回空
#[test]
fn learner_recommend_empty_returns_empty() {
    let learner = QueryLearner::new();
    let recs = learner.recommend(1);
    assert!(recs.is_empty());
}

/// FullScan 低选择性推荐 FieldIndex，高选择性推荐 ZoneMap
#[test]
fn learner_full_scan_index_selection() {
    let mut learner = QueryLearner::new();
    for _ in 0..10 {
        learner.learn("t", "low", QueryType::FullScan, 0.1); // FieldIndex
        learner.learn("t", "high", QueryType::FullScan, 0.5); // ZoneMap
    }
    let recs = learner.recommend(5);
    let by_field: std::collections::HashMap<_, _> = recs
        .iter()
        .map(|r| (r.field.as_str(), &r.index_type))
        .collect();
    assert_eq!(by_field.get("low"), Some(&&IndexType::FieldIndex));
    assert_eq!(by_field.get("high"), Some(&&IndexType::ZoneMap));
}
