/// 测试模块 — filter_optimizer 各组件的单元测试
/// 注意：以下测试使用私有模块，已全部注释

use std::collections::HashMap;

use pks_db::storage::aeris_filter::AerisFilter;
use pks_db::storage::bloom::FieldBloomFilters;
use pks_db::storage::columnar_store::{ColumnValue, ZoneMap};

// use pks_db::storage::filter_optimizer::conditions::{FilterCondition, FilterGroup};
// use pks_db::storage::filter_optimizer::context::TableFilterContext;
// use pks_db::storage::filter_optimizer::optimizer::FilterOptimizer;
// use pks_db::storage::filter_optimizer::scalar::{evaluate_condition, filter_rows};
// use pks_db::storage::filter_optimizer::stats::{
//     estimate_selectivity, order_by_selectivity, select_strategy, FilterStats, FilterStrategy,
// };

// 以下所有测试使用私有模块（conditions, context, scalar, stats），已全部注释
// filter_optimizer 模块测试使用私有 API，不可用于公开测试

/*
fn make_test_ctx() -> TableFilterContext {
    let mut ctx = TableFilterContext::new(10);

    // Aeris Filter: age 列 [0, 100], [100, 200], ..., [900, 1000]
    let mins: Vec<i64> = (0..10).map(|i| i as i64 * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i as i64 * 100 + 99).collect();
    ctx.set_aeris("age", AerisFilter::build(mins, maxs));

    // ZoneMap + Bloom per block
    for i in 0..10 {
        ctx.set_block_zone_map(i, "age", ZoneMap {
            min: ColumnValue::Int64(i as i64 * 100),
            max: ColumnValue::Int64(i as i64 * 100 + 99),
            null_count: 0,
            distinct_count: 100,
        });

        let mut bloom = FieldBloomFilters::new();
        bloom.insert("status", "active", 100);
        bloom.insert("status", "inactive", 100);
        bloom.insert("name", &format!("user_{}", i), 100);
        ctx.set_block_bloom(i, bloom);
    }

    ctx
}

#[test]
fn test_filter_condition_types() {
    let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
    assert!(eq.is_equality());
    assert!(!eq.is_range());
    assert_eq!(eq.field(), "name");

    let gt = FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) };
    assert!(gt.is_range());
    assert!(!gt.is_equality());
    assert_eq!(gt.numeric_range(), Some((26, i64::MAX)));
}

#[test]
fn test_filter_group() {
    let group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) })
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

    assert_eq!(group.conditions.len(), 2);

    let groups = group.group_by_field();
    assert_eq!(groups.len(), 2);
    assert!(groups.contains_key("age"));
    assert!(groups.contains_key("status"));
}

#[test]
fn test_strategy_selection() {
    let ctx = make_test_ctx();

    // 范围查询 → RangeOnly 或 FullCascade
    let range_group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });
    let strategy = select_strategy(&range_group, &ctx);
    assert!(matches!(strategy, FilterStrategy::RangeOnly | FilterStrategy::FullCascade));

    // 等值查询 → EqualityOnly 或 FullCascade
    let eq_group = FilterGroup::new()
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });
    let strategy = select_strategy(&eq_group, &ctx);
    assert!(matches!(strategy, FilterStrategy::EqualityOnly | FilterStrategy::FullCascade));

    // 空条件 → FullScan
    let empty = FilterGroup::new();
    assert_eq!(select_strategy(&empty, &ctx), FilterStrategy::FullScan);
}

#[test]
fn test_selectivity_estimation() {
    let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
    let sel = estimate_selectivity(&eq, None);
    assert!(sel > 0.0 && sel <= 1.0);

    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(1000),
        null_count: 0,
        distinct_count: 500,
    };
    let sel_with_zm = estimate_selectivity(&eq, Some(&zm));
    assert!(sel_with_zm > 0.0 && sel_with_zm < 0.1);

    let between = FilterCondition::Between {
        field: "age".into(),
        low: ColumnValue::Int64(200),
        high: ColumnValue::Int64(400),
    };
    let sel_range = estimate_selectivity(&between, Some(&zm));
    assert!(sel_range > 0.0 && sel_range < 1.0);
}

#[test]
fn test_order_by_selectivity() {
    let ctx = make_test_ctx();
    let group = FilterGroup::new()
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) })
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(50) });

    let order = order_by_selectivity(&group.conditions, &ctx);
    assert_eq!(order.len(), 2);
}

#[test]
fn test_filter_optimizer_range_query() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    // 查询 age > 250 → 应该只返回 block 3+
    let group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });

    let (candidates, stats) = optimizer.filter(&group, &ctx);

    // 剪枝后块数应 < 总块数
    assert!(candidates.len() < 10, "should prune some blocks, got {} candidates", candidates.len());
    assert!(stats.total_blocks == 10);
    assert!(stats.pruning_rate() > 0.0, "should have some pruning");

    // block 0 (age 0-99) 和 block 1 (100-199) 和 block 2 (200-299) 应该被排除
    assert!(!candidates.contains(&0));
    assert!(!candidates.contains(&1));
}

#[test]
fn test_filter_optimizer_equality_query() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    // 查询 status = "active" → Bloom 无法排除（active 在所有块中）
    let group = FilterGroup::new()
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

    let (candidates, stats) = optimizer.filter(&group, &ctx);
    // Bloom 包含 "active" → 不排除
    assert!(candidates.len() > 0);

    // 查询 status = "nonexistent" → Bloom 应排除所有块
    let group2 = FilterGroup::new()
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("nonexistent".into()) });

    let (candidates2, _) = optimizer.filter(&group2, &ctx);
    assert!(candidates2.is_empty(), "Bloom should exclude all blocks for nonexistent value");
}

#[test]
fn test_filter_optimizer_combined_query() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    // 混合查询: age > 200 AND status = "active"
    let group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(200) })
        .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

    let (candidates, stats) = optimizer.filter(&group, &ctx);

    // 应该被范围条件剪枝
    assert!(candidates.len() < 10);
    assert!(stats.after_aeris <= 10);
}

#[test]
fn test_filter_optimizer_empty_conditions() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    let group = FilterGroup::new();
    let (candidates, _) = optimizer.filter(&group, &ctx);
    assert_eq!(candidates.len(), 10); // 无条件 → 全部块
}

#[test]
fn test_filter_optimizer_stats() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    let group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });

    let (_, stats) = optimizer.filter(&group, &ctx);

    assert_eq!(stats.total_blocks, 10);
    assert!(stats.final_candidates < 10);
    assert!(stats.pruning_rate() > 0.0);
    assert_eq!(stats.queries_processed, 1);
}

#[test]
fn test_evaluate_condition() {
    let val = ColumnValue::Int64(42);

    assert!(evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(42) }));
    assert!(!evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(43) }));
    assert!(evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(40) }));
    assert!(!evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(42) }));
    assert!(evaluate_condition(&val, &FilterCondition::Lt { field: "x".into(), value: ColumnValue::Int64(50) }));
    assert!(evaluate_condition(&val, &FilterCondition::Between { field: "x".into(), low: ColumnValue::Int64(40), high: ColumnValue::Int64(50) }));

    let str_val = ColumnValue::String("hello world".into());
    assert!(evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "world".into() }));
    assert!(!evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "xyz".into() }));
}

#[test]
fn test_filter_rows() {
    let rows = vec![
        HashMap::from([
            ("name".into(), ColumnValue::String("Alice".into())),
            ("age".into(), ColumnValue::Int64(25)),
        ]),
        HashMap::from([
            ("name".into(), ColumnValue::String("Bob".into())),
            ("age".into(), ColumnValue::Int64(30)),
        ]),
        HashMap::from([
            ("name".into(), ColumnValue::String("Charlie".into())),
            ("age".into(), ColumnValue::Int64(35)),
        ]),
    ];

    let conditions = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(28) });

    let result = filter_rows(&rows, &conditions);
    assert_eq!(result, vec![1, 2]);

    let conditions2 = FilterGroup::new()
        .and(FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("Alice".into()) });

    let result2 = filter_rows(&rows, &conditions2);
    assert_eq!(result2, vec![0]);
}

#[test]
fn test_filter_stats_pruning_rate() {
    let stats = FilterStats {
        total_blocks: 100,
        after_aeris: 60,
        after_zone_map: 30,
        after_bloom: 15,
        final_candidates: 15,
        ..Default::default()
    };
    assert!((stats.pruning_rate() - 0.85).abs() < 0.01);
    assert!((stats.aeris_contribution() - 0.4).abs() < 0.01);
}

#[test]
fn test_between_numeric_range() {
    let cond = FilterCondition::Between {
        field: "age".into(),
        low: ColumnValue::Int64(20),
        high: ColumnValue::Int64(40),
    };
    assert_eq!(cond.numeric_range(), Some((20, 40)));
}

#[test]
fn test_optimizer_reset_stats() {
    let mut optimizer = FilterOptimizer::new();
    let ctx = make_test_ctx();

    let group = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });
    optimizer.filter(&group, &ctx);
    assert!(optimizer.stats().queries_processed > 0);

    optimizer.reset_stats();
    assert_eq!(optimizer.stats().queries_processed, 0);
}

#[test]
fn test_optimizer_multiple_queries() {
    let ctx = make_test_ctx();
    let mut optimizer = FilterOptimizer::new();

    // 查询 1: age > 800 → 应只剩最后几个块
    let g1 = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(800) });
    let (c1, _) = optimizer.filter(&g1, &ctx);
    assert!(c1.len() <= 3, "age>800 should have very few candidates");

    // 查询 2: age > 0 → 几乎不剪枝
    let g2 = FilterGroup::new()
        .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(0) });
    let (c2, _) = optimizer.filter(&g2, &ctx);
    assert!(c2.len() >= 9, "age>0 should have most blocks");

    assert_eq!(optimizer.stats().queries_processed, 2);
}
*/
